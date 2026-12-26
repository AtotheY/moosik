//! Palette, typography, icons, metrics, and the base egui style.
//!
//! The structure here — a semantic `Palette` with light and dark variants, plus Inter registered
//! once per weight — is adapted from fastpotify's `src/theme.rs`, which is MIT
//! licensed (Copyright (c) Carmine Paolino). The colours, metrics and icon set are our own.
//!
//! Design intent: *dense content, fancy shell*. Rows are tight; the polish lives in the frameless
//! window, the shadows and the scheme. Transitions are bounded and pointer-started, so an app
//! nobody is touching still asks for no frames.

#![allow(dead_code)] // design system built ahead of the pages that consume it

use egui::{Color32, CornerRadius, Stroke};

pub mod custom;
mod ramp;

// ---------------------------------------------------------------------------------------------
// Metrics
// ---------------------------------------------------------------------------------------------

/// Cards, buttons, cover art at rest sizes; the art's own radius grows from this with its
/// size, up to [`ART_RADIUS_MAX`].
pub const RADIUS: u8 = 8;
/// The most a cover's corners ever round. A 200px card at a fixed 8 reads nearly square —
/// the curve has to grow with the art, but a radius past this starts eating the image.
pub const ART_RADIUS_MAX: u8 = 16;
/// Inputs and chips.
pub const RADIUS_SMALL: u8 = 4;
/// The frameless window itself.
pub const WINDOW_RADIUS: u8 = 20;

pub const ROW_HEIGHT: f32 = 56.0;
pub const ART_SIZE: f32 = 40.0;
/// A track row's title. A step above the subtitle's 12 so the song reads first and the credits
/// under it second, without losing the list's density.
pub const ROW_TITLE_PT: f32 = 14.0;
/// A page's own title — "Your library", "Settings", "Results for …". Well clear of the section
/// headings under it, so the page reads title, then sections, then rows.
pub const PAGE_TITLE_PT: f32 = 26.0;
/// A section heading inside a page — "Listen again", "Top songs", "Albums". A clear step above
/// a row title; at the row title's own size the sections dissolved into their contents.
pub const SECTION_PT: f32 = 20.0;
/// Where a track row's number/art block starts, from the row's own left edge: the content's room
/// inside the row's hover and selection fill, which spans the whole row. At zero the number (or
/// the cover, on rows without one) touched the fill's edge. The card's own side inset.
pub const ROW_LEFT_INSET: f32 = 8.0;
/// The width of a numbered list's rank column before the art. Zero on unnumbered rows.
pub const ROW_NUMBER_W: f32 = 26.0;
/// The gap between a number and the cover beside it — the padding that keeps the two from
/// reading as one unit.
pub const ROW_NUMBER_GAP: f32 = 12.0;
pub const PLAYER_BAR_HEIGHT: f32 = 88.0;
pub const SIDEBAR_WIDTH: f32 = 280.0;
/// How far the sidebar can be dragged either way, as a sidebar with names in it.
pub const SIDEBAR_MIN: f32 = 200.0;
pub const SIDEBAR_MAX: f32 = 400.0;
/// The sidebar folded down to an icon rail: the nav icons and the playlists' covers, nothing else.
/// Its card is 64 wide and the 8 pt padding leaves 48, the width of a nav pill with its icon
/// 24 pt in, so the icon is centred without being moved, and room for a 44 pt cover.
pub const SIDEBAR_RAIL: f32 = 72.0;
/// Where a dragged sidebar stops being a sidebar and becomes the rail. Below this it already draws
/// the rail, and lets go as one. Close to the rail's own width rather than halfway to the minimum:
/// at 136 the icons sat centred in a card still twice the rail's width, a layout that only made
/// sense once the sidebar was nearly as narrow as the rail it was turning into.
pub const SIDEBAR_SNAP_AT: f32 = 100.0;

/// Whether a sidebar `panel_w` wide, margin included, is drawn as the icon rail.
pub fn sidebar_is_rail(panel_w: f32) -> bool {
    panel_w < SIDEBAR_SNAP_AT
}

/// The width a dragged sidebar settles at when let go: the rail, or at least [`SIDEBAR_MIN`]. The
/// widths between are where the names are cut to a few letters, so none is kept.
pub fn snap_sidebar_width(w: f32) -> f32 {
    if sidebar_is_rail(w) {
        SIDEBAR_RAIL
    } else {
        w.max(SIDEBAR_MIN)
    }
}
pub const UPNEXT_WIDTH: f32 = 288.0;
/// The queue/lyrics panel's drag range. The floor is what the lyrics need to set a line without
/// breaking every other word; the ceiling is further capped at 40% of the window.
pub const UPNEXT_MIN: f32 = 240.0;
pub const UPNEXT_MAX: f32 = 480.0;
pub const TITLEBAR_HEIGHT: f32 = 56.0;

/// The narrowest the page card is allowed to get. Home sets a song column no narrower than 340
/// points and the card pads each side by [`PANEL_RADIUS`]; below this a page reads as a sliver
/// beside its panels, which is what a queue and lyrics open in a small window used to do to it.
pub const PAGE_MIN_W: f32 = 400.0;
/// The narrowest the window goes: the icon rail beside the page card at its floor, nothing to the
/// right. Small enough for a window snapped to half of a portrait 1080 screen (540) or to a
/// quarter of most screens, which Windows' snapping hands over whatever the app's floor.
pub const WINDOW_MIN_W: f32 = SIDEBAR_RAIL + PAGE_MIN_W + 3.0 * GUTTER;
/// How strong a card's edge is: the share of the text colour it is drawn in.
pub const CARD_EDGE_STRENGTH: f32 = 0.09;
/// The window's least height.
pub const WINDOW_MIN_H: f32 = 480.0;

/// The width the gutters between the shell's cards take: one on each outer edge and one between
/// neighbours, so a fourth when the queue/lyrics panel is open.
fn gutters_w(right_open: bool) -> f32 {
    GUTTER * if right_open { 4.0 } else { 3.0 }
}

/// The narrowest window that holds the whole shell with the page card at its floor: the sidebar
/// with its names, and the queue/lyrics panel too when `right_open`. Narrower than this the
/// window still shrinks, to [`WINDOW_MIN_W`], and the shell sheds what does not fit instead: the
/// right panel first ([`right_panel_fits`]), then the sidebar's names ([`panel_limits`]).
pub fn shell_width(right_open: bool) -> f32 {
    let right = if right_open { UPNEXT_MIN } else { 0.0 };
    SIDEBAR_MIN + right + PAGE_MIN_W + gutters_w(right_open)
}

/// Whether the queue/lyrics panel is drawn in a window `screen_w` wide. Narrower, it stays open
/// but is not shown, and comes back as soon as the window is wide enough again.
pub fn right_panel_fits(screen_w: f32) -> bool {
    screen_w >= shell_width(true)
}

/// The most the sidebar and the right panel may each take in a window `screen_w` wide, so the
/// page card keeps [`PAGE_MIN_W`]. The right panel yields first, being auxiliary; the sidebar
/// only once that is at its floor, and below that floor it is the icon rail. `sidebar_w` is the
/// sidebar's width as it stands.
/// Returns `(sidebar_max, right_max)`, each never under its own floor and never over its usual
/// ceiling (`right_cap` is the panel's own, which also depends on the window).
pub fn panel_limits(screen_w: f32, sidebar_w: f32, right_open: bool, right_cap: f32) -> (f32, f32) {
    let room = (screen_w - gutters_w(right_open) - PAGE_MIN_W).max(0.0);
    let right_floor = if right_open { UPNEXT_MIN } else { 0.0 };
    let sidebar_room = room - right_floor;
    // No room for the names: the rail, not a width between it and the minimum, where the names
    // are cut to a few letters.
    let sidebar_max = if sidebar_room < SIDEBAR_MIN {
        SIDEBAR_RAIL
    } else {
        SIDEBAR_MAX.min(sidebar_room)
    };
    let right_max = right_cap
        .min(room - sidebar_w.clamp(SIDEBAR_RAIL, sidebar_max))
        .max(UPNEXT_MIN);
    (sidebar_max, right_max)
}

/// The gap between panels, through which the window background shows.
///
/// The shell is rounded cards floating on a near-black gutter rather than flat panels divided by
/// hairlines. It is the single strongest cue that separates this look from a plain toolkit
/// layout, and it costs an outer margin rather than any layout arithmetic.
pub const GUTTER: f32 = 8.0;

/// The corner radius of those cards — the page card, the sidebar's, the queue panel's.
///
/// Ten read as a chamfer on a card a thousand points wide; sixteen still read short at the top,
/// where the header wash meets the gutter at full contrast and the eye measures the curve
/// hardest. Twenty is where the curve survives that scrutiny. The header wash caps itself in
/// the same constant, so the tint never pokes past the card's own corners.
pub const PANEL_RADIUS: u8 = 20;

/// Every card's inner margins: a small side padding, and none top or bottom.
///
/// The sides keep text off the card's own edge. The top and bottom are zero on purpose: each
/// card's scroll viewport runs its full height, so content is clipped at the card's top and
/// bottom edges instead of at a margin inside them — the whole card is content, and the cut
/// lands on the card's silhouette. The rounded corners that clip cannot follow are covered by
/// [`crate::widgets::paint_corner_notches`].
pub const CARD_INSET: egui::Margin = egui::Margin {
    left: 8,
    right: 8,
    top: 0,
    bottom: 0,
};

/// [`CARD_INSET`]'s side padding as a scalar, for the corner repaint on the rail and queue cards.
pub const CARD_INSET_X: f32 = 8.0;

/// The page card's inner margins. Wider at the sides than the rail and queue cards: the page
/// holds titles, grids and long lists, and at 8 they sat cramped against the card's rounded
/// edge. At the card radius the content column clears the corners outright, so no content
/// ever reaches outside the silhouette.
pub const PAGE_INSET: egui::Margin = egui::Margin {
    left: PANEL_RADIUS as i8,
    right: PANEL_RADIUS as i8,
    top: 0,
    bottom: 0,
};

/// [`PAGE_INSET`]'s side padding as a scalar, for the geometry that grows the page's content
/// rect back out to the card's own edges — the header wash, the artist hero, the corner repaint.
pub const PAGE_INSET_X: f32 = PANEL_RADIUS as f32;

/// The page header's own top gap inside the content card.
///
/// The card has no top margin any more, so this is the whole distance from its top edge to the
/// header's art — the same distance the art has from the card's side, so the cover sits square
/// in the corner rather than closer to one edge than the other. Shared by the real header and
/// the loading skeleton, which would otherwise jump when the page arrives.
pub const HEADER_TOP_PAD: f32 = PAGE_INSET_X;

/// A rail row: cover, title, author.
pub const RAIL_ROW_HEIGHT: f32 = 60.0;
/// A row of the icon rail: just the cover, and a little air round it.
pub const RAIL_ROW_HEIGHT_COMPACT: f32 = 52.0;
/// Cover size on a rail row.
pub const RAIL_ART_SIZE: f32 = 44.0;
/// A sidebar nav row — Home, Search, Library.
pub const NAV_HEIGHT: f32 = 44.0;

/// Width of the invisible band along each window edge that begins a resize.
pub const RESIZE_HANDLE: f32 = 6.0;

/// How long a hover or press takes to settle.
///
/// The speed budget originally forbade animation outright, on the grounds that it implies
/// continuous repaint — correct in general, and the reason the app felt inert. The rule that
/// replaces it: every transition is bounded, driven by `Context::animate_bool_with_time`, and
/// begins only from a pointer interaction. An app nobody is touching still asks for no frames,
/// which is exactly what the idle phase of `scripts/perf.sh` measures.
pub const HOVER_FADE_SECS: f32 = 0.12;

// ---------------------------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub dark: bool,
    /// Behind everything, including the rounded window corners.
    pub window: Color32,
    pub glow: Option<Color32>,
    pub switch_on: Option<Color32>,
    pub panel: Color32,
    pub surface: Color32,
    pub surface_hover: Color32,
    pub surface_active: Color32,
    pub outline: Color32,
    pub text: Color32,
    pub secondary: Color32,
    pub dim: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub on_accent: Color32,
    pub danger: Color32,
    pub warning: Color32,
    pub overlay: Color32,
    pub shadow: Color32,
    /// How opaque the gutter, the top bar and the player bar paint. 1.0 unless the acrylic
    /// mode is on.
    ///
    /// Two scalars rather than alpha in the colour slots, because the slots are read for more
    /// than backgrounds: `window` is also the *label* colour of a selected chip, and `surface`
    /// and `accent` are dimmed by `gamma_multiply` on a press. An alpha stored in either would
    /// paint half-transparent text and double-dim a press.
    pub gutter_alpha: f32,
    /// How opaque a card's own fill paints, given the gutter is already down underneath it.
    pub card_alpha: f32,
    /// How opaque a small control's fill (a chip, the search pill) paints on the shell. Those
    /// fills are solid `surface` colours, which on a see-through window read as dark slabs
    /// pasted over the glass; this lets the backdrop show through them in step with the shell.
    pub glass_alpha: f32,
    /// Whether each card is drawn with a thin edge.
    pub card_outline: bool,
}

impl Palette {
    /// The accent, for text: the playing song's title, the active lyric line. A theme whose
    /// accent is too light (or dark) to read as text on its cards gets it pulled toward its own
    /// text colour until it clears AA; one that already reads keeps its accent exactly. Buttons,
    /// fills and icons keep [`Self::accent`].
    pub fn accent_text(&self) -> Color32 {
        ramp::lift_to(
            self.accent,
            self.text,
            self.panel,
            ramp::ACCENT_TEXT_MIN_CONTRAST,
        )
    }

    /// The default theme's dark palette. Kept as a name because half the app's tests and the
    /// `--decorated` fallback path reach for it directly.
    pub fn dark() -> Self {
        custom::fallback(true).palette()
    }

    pub fn light() -> Self {
        custom::fallback(false).palette()
    }

    /// A copy that paints its backgrounds at `opacity`.
    ///
    /// The gutter and a card are painted one on top of the other, so a single alpha would leave
    /// the card — the biggest surface on screen, and the one people mean by "acrylic" — at
    /// `1 - (1 - a)²`, near-opaque at any value the gutter can survive. So each level names what
    /// the two should *composite* to, and the card's own fill alpha is solved for.
    pub fn with_opacity(mut self, opacity: crate::settings::Opacity) -> Self {
        let (gutter, card) = (opacity.gutter(), opacity.card());
        self.gutter_alpha = gutter;
        self.card_alpha = if gutter >= 1.0 {
            1.0
        } else {
            ((card - gutter) / (1.0 - gutter)).clamp(0.0, 1.0)
        };
        // Down to 0.40 at the sheerest the gutter goes: below that a chip stops reading as a
        // shape at all, and above it the slab look comes back.
        let sheer = ((1.0 - gutter) / 0.55).clamp(0.0, 1.0);
        self.glass_alpha = 1.0 - 0.60 * sheer;
        // The text tones were tuned against a solid card. With the backdrop showing through, the
        // faint ones (counts, times, icons) lose the contrast they were chosen for, and nothing
        // behind the window is known. So the further the shell thins, the closer they sit to
        // the full text colour.
        self.dim = self.dim.lerp_to_gamma(self.text, 0.45 * sheer);
        self.secondary = self.secondary.lerp_to_gamma(self.text, 0.25 * sheer);
        self
    }

    /// A hover, pressed or selected fill at strength `t`: `base` veiled the way [`Self::glass`]
    /// veils a resting fill, then scaled by `t`. On an opaque window exactly
    /// `base.gamma_multiply(t)`, as it always was. The veil goes on first because it blends in
    /// premultiplied space and wants an opaque colour.
    pub fn glass_state(&self, base: Color32, t: f32) -> Color32 {
        self.glass(base).gamma_multiply(t)
    }

    /// A copy that draws, or leaves out, the thin edge around each card.
    pub fn with_card_outline(mut self, on: bool) -> Self {
        self.card_outline = on;
        self
    }

    /// The edge colour of a card: the text colour, faint. `None` when outlines are off.
    pub fn card_edge(&self) -> Option<Color32> {
        self.card_outline
            .then(|| self.text.gamma_multiply(CARD_EDGE_STRENGTH))
    }

    /// A small control's resting fill as painted. Unchanged on an opaque window; on a see-through
    /// one it is lifted a touch toward the text colour and let through, a frosted veil that keeps
    /// its shape against the backdrop without sitting on it like a solid piece.
    pub fn glass(&self, fill: Color32) -> Color32 {
        if self.glass_alpha >= 1.0 {
            return fill;
        }
        fill.lerp_to_gamma(self.text, 0.12)
            .gamma_multiply(self.glass_alpha)
    }

    /// The window background as painted: the gutter colour at the shell's opacity.
    pub fn window_fill(&self) -> Color32 {
        self.window.gamma_multiply(self.gutter_alpha)
    }

    /// A card's fill as painted. Composites with [`Self::window_fill`] underneath it.
    pub fn card_fill(&self) -> Color32 {
        self.panel.gamma_multiply(self.card_alpha)
    }

    pub(crate) fn shell_fill(&self) -> Color32 {
        if self.glow.is_some() {
            self.panel.gamma_multiply(self.card_alpha.min(0.34))
        } else {
            self.card_fill()
        }
    }

    pub(crate) fn control_fill(&self, hover: f32) -> Color32 {
        if self.glow.is_some() {
            self.text
                .gamma_multiply((0.095 + hover * 0.09) * self.glass_alpha)
        } else {
            self.glass(crate::widgets::mix(self.surface, self.surface_hover, hover))
        }
    }

    pub(crate) fn layered_panels(&self) -> bool {
        self.glow.is_some() || self.translucent()
    }

    pub(crate) fn highlight_radius(&self) -> CornerRadius {
        CornerRadius::same(if self.glow.is_some() {
            PANEL_RADIUS - CARD_INSET.left as u8
        } else {
            RADIUS
        })
    }

    pub(crate) fn glow_strength(&self, colour: Color32, peak: f32) -> f32 {
        for step in (1..=20).rev() {
            let strength = step as f32 / 20.0;
            let light = colour.gamma_multiply(peak * strength);
            let background = Color32::from_rgb(
                self.window.r().saturating_add(light.r()),
                self.window.g().saturating_add(light.g()),
                self.window.b().saturating_add(light.b()),
            );
            if ramp::contrast(background, self.dim) >= ramp::DIM_MIN_CONTRAST
                && ramp::contrast(background, self.secondary) >= ramp::SECONDARY_MIN_CONTRAST
            {
                return strength * self.gutter_alpha;
            }
        }
        0.0
    }

    /// Whether anything shows through. What the blur asks before it bothers.
    pub fn translucent(&self) -> bool {
        self.gutter_alpha < 1.0
    }
}

pub(crate) fn verification_accent(provider: crate::model::Provider, backdrop: Color32) -> Color32 {
    use crate::model::Provider;
    let dark = ramp::luminance(backdrop) <= 0.18;
    let toward = if dark { Color32::WHITE } else { Color32::BLACK };
    let color = match (provider, dark) {
        (Provider::YouTubeMusic, true) => Color32::from_rgb(255, 113, 113),
        (Provider::YouTubeMusic, false) => Color32::from_rgb(183, 32, 52),
        (Provider::Spotify, true) => Color32::from_rgb(69, 217, 129),
        (Provider::Spotify, false) => Color32::from_rgb(17, 107, 56),
        (Provider::Local, _) => toward,
    };
    ramp::lift_to(color, toward, backdrop, ramp::ACCENT_TEXT_MIN_CONTRAST)
}

// ---------------------------------------------------------------------------------------------
// Typography
// ---------------------------------------------------------------------------------------------

const INTER_MEDIUM: &str = "inter-medium";
const INTER_SEMIBOLD: &str = "inter-semibold";
const INTER_BOLD: &str = "inter-bold";
/// The emoji face, shared by every weight — emoji have no weights to speak of.
const EMOJI: &str = "noto-emoji";

// `FontFamily::Name` wraps an `Arc<str>` precisely so it is cheap to clone, but `"…".into()`
// builds a fresh one — a heap allocation and copy — on every call, and `medium()`/`semibold()`
// are called a few times per visible row. Build each once; a clone is then a refcount bump.
static FAMILY_MEDIUM: std::sync::LazyLock<egui::FontFamily> =
    std::sync::LazyLock::new(|| egui::FontFamily::Name(INTER_MEDIUM.into()));
static FAMILY_SEMIBOLD: std::sync::LazyLock<egui::FontFamily> =
    std::sync::LazyLock::new(|| egui::FontFamily::Name(INTER_SEMIBOLD.into()));
static FAMILY_BOLD: std::sync::LazyLock<egui::FontFamily> =
    std::sync::LazyLock::new(|| egui::FontFamily::Name(INTER_BOLD.into()));

pub fn regular(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Proportional)
}

pub fn medium(size: f32) -> egui::FontId {
    egui::FontId::new(size, FAMILY_MEDIUM.clone())
}

pub fn semibold(size: f32) -> egui::FontId {
    egui::FontId::new(size, FAMILY_SEMIBOLD.clone())
}

pub fn bold(size: f32) -> egui::FontId {
    egui::FontId::new(size, FAMILY_BOLD.clone())
}

/// Inter is a variable font, but egui picks one instance per registered face. Registering the
/// same bytes several times, each pinned to a different `wght` coordinate, is how you get real
/// weights rather than faked ones.
pub(crate) fn install_fonts(ctx: &egui::Context) {
    use egui::epaint::text::VariationCoords;
    use egui::{FontData, FontDefinitions, FontFamily};
    use std::sync::Arc;

    const INTER: &[u8] = include_bytes!("../../../assets/fonts/InterVariable.ttf");
    // Playlist names are full of emoji. egui's bundled emoji faces are a 2006-era subset — 🗿 and
    // ↖️ are there, 🫧 is not, and a codepoint no face covers is drawn as a replacement box. Noto
    // Emoji (OFL, monochrome) covers the modern set, including the VARIATION SELECTOR-16 that
    // follows half of them and would otherwise draw a box of its own.
    //
    // Monochrome is the ceiling, not a preference: epaint rasterises glyph *outlines* through
    // skrifa and reads neither COLR nor the CBDT bitmaps that `NotoColorEmoji.ttf` is made of, so
    // a colour face here would render nothing at all.
    const NOTO_EMOJI: &[u8] = include_bytes!("../../../assets/fonts/NotoEmoji.ttf");

    let weighted = |weight: f32| {
        let mut data = FontData::from_static(INTER);
        data.tweak.coords = VariationCoords::new([(b"wght", weight)]);
        Arc::new(data)
    };

    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert("inter".to_owned(), weighted(400.0));
    fonts.font_data.insert(
        EMOJI.to_owned(),
        Arc::new(FontData::from_static(NOTO_EMOJI)),
    );
    fonts
        .font_data
        .insert(INTER_MEDIUM.to_owned(), weighted(500.0));
    fonts
        .font_data
        .insert(INTER_SEMIBOLD.to_owned(), weighted(600.0));
    fonts
        .font_data
        .insert(INTER_BOLD.to_owned(), weighted(700.0));

    let mut system_names = Vec::new();
    for (name, bytes) in system_fonts() {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
        system_names.push(name.to_owned());
    }
    let head = fonts.families.entry(FontFamily::Proportional).or_default();
    head.insert(0, "inter".to_owned());
    head.insert(1, EMOJI.to_owned());
    head.splice(2..2, system_names);

    let fallbacks: Vec<String> = fonts.families[&FontFamily::Proportional]
        .iter()
        .skip(1)
        .cloned()
        .collect();
    for name in [INTER_MEDIUM, INTER_SEMIBOLD, INTER_BOLD] {
        let mut family = vec![name.to_owned()];
        family.extend(fallbacks.iter().cloned());
        fonts.families.insert(FontFamily::Name(name.into()), family);
    }

    ctx.set_fonts(fonts);
}

fn system_fonts() -> Vec<(&'static str, &'static [u8])> {
    use std::path::Path;

    #[cfg(target_os = "windows")]
    let root = std::env::var_os("WINDIR").unwrap_or_else(|| r"C:\Windows".into());
    #[cfg(target_os = "windows")]
    let root = Path::new(&root).join("Fonts");
    #[cfg(not(target_os = "windows"))]
    let root = Path::new("/");

    #[cfg(target_os = "windows")]
    const GROUPS: &[(&str, &[&str])] = &[
        (
            "system-cjk-jp",
            &[
                // Yu Gothic ships on Windows 10 and 11; Meiryo and MS Gothic are the older
                // installs.
                "YuGothM.ttc",
                "meiryo.ttc",
                "msgothic.ttc",
            ],
        ),
        ("system-cjk-kr", &["malgun.ttf", "gulim.ttc", "batang.ttc"]),
        ("system-cjk-sc", &["msyh.ttc", "msjh.ttc", "simsun.ttc"]),
        ("system-ui", &["segoeui.ttf", "arial.ttf"]),
        ("system-indic", &["Nirmala.ttc", "nirmala.ttf"]),
        ("system-thai", &["LeelawUI.ttf", "tahoma.ttf"]),
    ];
    // macOS ships these with the system; PingFang lives in a private framework, so Hiragino Sans
    // GB stands in for Simplified Chinese.
    #[cfg(target_os = "macos")]
    const GROUPS: &[(&str, &[&str])] = &[
        (
            "system-cjk-jp",
            &[
                "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
                "/System/Library/Fonts/ヒラギノ角ゴシック W4.ttc",
            ],
        ),
        (
            "system-cjk-kr",
            &["/System/Library/Fonts/AppleSDGothicNeo.ttc"],
        ),
        (
            "system-cjk-sc",
            &[
                "/System/Library/Fonts/Hiragino Sans GB.ttc",
                "/System/Library/Fonts/STHeiti Light.ttc",
            ],
        ),
        ("system-arabic", &["/System/Library/Fonts/GeezaPro.ttc"]),
        (
            "system-ui",
            &["/System/Library/Fonts/Supplemental/Arial.ttf"],
        ),
        (
            "system-devanagari",
            &["/System/Library/Fonts/KohinoorDevanagari.ttc"],
        ),
        (
            "system-bengali",
            &["/System/Library/Fonts/KohinoorBangla.ttc"],
        ),
        ("system-thai", &["/System/Library/Fonts/Thonburi.ttc"]),
    ];
    // Fedora and Arch keep Noto under `opentype/noto`, Debian and KDE under `noto-cjk`; the
    // Regular weight is preferred so titles match the UI's own voice, and the DemiLight
    // commonly-installed variant fills in where it does not exist.
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    const GROUPS: &[(&str, &[&str])] = &[
        (
            "system-cjk",
            &[
                "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/noto-cjk/NotoSansCJK-DemiLight.ttc",
                "/usr/share/fonts/opentype/noto/NotoSansCJK-DemiLight.ttc",
                "/usr/share/fonts/noto-cjk/NotoSansCJK.ttc",
            ],
        ),
        (
            "system-arabic",
            &[
                "/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf",
                "/usr/share/fonts/noto/NotoSansArabic-Regular.ttf",
                "/usr/share/fonts/google-noto-sans-arabic-fonts/NotoSansArabic[wght].ttf",
            ],
        ),
        (
            "system-ui",
            &[
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                "/usr/share/fonts/dejavu/DejaVuSans.ttf",
                "/usr/share/fonts/TTF/DejaVuSans.ttf",
            ],
        ),
        (
            "system-devanagari",
            &[
                "/usr/share/fonts/truetype/noto/NotoSansDevanagari-Regular.ttf",
                "/usr/share/fonts/noto/NotoSansDevanagari-Regular.ttf",
            ],
        ),
        (
            "system-bengali",
            &[
                "/usr/share/fonts/truetype/noto/NotoSansBengali-Regular.ttf",
                "/usr/share/fonts/noto/NotoSansBengali-Regular.ttf",
            ],
        ),
        (
            "system-thai",
            &[
                "/usr/share/fonts/truetype/noto/NotoSansThai-Regular.ttf",
                "/usr/share/fonts/noto/NotoSansThai-Regular.ttf",
            ],
        ),
    ];

    GROUPS
        .iter()
        .filter_map(|(name, paths)| {
            paths
                .iter()
                .find_map(|path| mapped_font(&root.join(path)).map(|bytes| (*name, bytes)))
        })
        .collect()
}

fn mapped_font(path: &std::path::Path) -> Option<&'static [u8]> {
    let file = std::fs::File::open(path).ok()?;
    // SAFETY: as in `emoji::load_font` — a font file replaced under a running process is seen
    // as changed bytes; skrifa bounds-checks every read and a bad parse yields fallback boxes,
    // never UB.
    let map = (unsafe { memmap2::Mmap::map(&file) }).ok()?;
    Some(&**Box::leak(Box::new(map)))
}

// ---------------------------------------------------------------------------------------------
// Setup
// ---------------------------------------------------------------------------------------------

/// Install fonts, icons and image loaders. Call once at startup.
pub fn install(ctx: &egui::Context) {
    install_fonts(ctx);
    crate::icons::register(ctx);
    egui_extras::install_image_loaders(ctx);
    // egui's native default is 40px per wheel line, which makes long lists scroll slowly. It is
    // a constant — set it once here, not on every frame.
    ctx.options_mut(|o| o.input_options.line_scroll_speed = 120.0);
}

/// Push a palette into egui's own style, so built-in widgets agree with our custom ones.
pub fn apply(ctx: &egui::Context, palette: &Palette) {
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    crate::webview_login::set_dark(palette.dark);
    let mut style = (*ctx.global_style()).clone();

    style.visuals = if palette.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    let v = &mut style.visuals;

    v.dark_mode = palette.dark;
    v.panel_fill = palette.panel;
    v.window_fill = palette.overlay;
    v.extreme_bg_color = palette.surface;
    v.faint_bg_color = palette.surface;
    v.code_bg_color = palette.surface;
    v.override_text_color = Some(palette.text);
    v.weak_text_color = Some(palette.secondary);
    v.hyperlink_color = palette.accent;
    v.selection.bg_fill = palette.accent.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, palette.accent);
    // No hairline borders on popups and menus: the overlay fill plus the shadow separates
    // them from the page, and every divider is supposed to be gone. Strokes drawn
    // explicitly — the toast, the window chrome, the focused search ring — are unaffected.
    v.window_stroke = Stroke::NONE;
    v.window_corner_radius = CornerRadius::same(RADIUS + 2);
    v.menu_corner_radius = CornerRadius::same(RADIUS);
    v.window_shadow = egui::epaint::Shadow {
        offset: [0, 8],
        blur: 28,
        spread: 0,
        color: palette.shadow,
    };
    v.popup_shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 16,
        spread: 0,
        color: palette.shadow,
    };

    let corner = CornerRadius::same(RADIUS_SMALL + 2);
    for w in [
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = corner;
        w.bg_stroke = Stroke::NONE;
        w.fg_stroke = Stroke::new(1.0, palette.text);
        w.expansion = 0.0;
    }
    // egui's own widgets grow a little under the pointer. Ours draw their own states — see
    // `widgets::lit` — so this only reaches the handful of stock widgets left (the settings
    // page, the sort row), and it keeps them feeling like the rest.
    v.widgets.hovered.expansion = 1.0;
    v.widgets.active.expansion = 0.0;
    v.widgets.inactive.bg_fill = palette.surface;
    v.widgets.inactive.weak_bg_fill = palette.surface;
    v.widgets.hovered.bg_fill = palette.surface_hover;
    v.widgets.hovered.weak_bg_fill = palette.surface_hover;
    v.widgets.active.bg_fill = palette.surface_active;
    v.widgets.active.weak_bg_fill = palette.surface_active;
    v.widgets.noninteractive.corner_radius = corner;
    v.widgets.noninteractive.bg_fill = palette.panel;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, palette.outline);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, palette.text);

    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    // No scrollbars anywhere: floating so none is carved out of a list's width, allocating no
    // width even while floating, and every opacity at zero so nothing paints in any state.
    // Set on the style rather than per `ScrollArea`, so the ones egui builds inside its own
    // popups are covered too and a scroll area added later cannot bring a bar back. Wheel,
    // drag and keyboard scrolling are untouched — this hides the indicator, not the scrolling.
    style.spacing.scroll.floating = true;
    style.spacing.scroll.bar_width = 0.0;
    style.spacing.scroll.floating_width = 0.0;
    style.spacing.scroll.floating_allocated_width = 0.0;
    style.spacing.scroll.bar_inner_margin = 0.0;
    style.spacing.scroll.bar_outer_margin = 0.0;
    style.spacing.scroll.foreground_color = false;
    for opacity in [
        &mut style.spacing.scroll.dormant_background_opacity,
        &mut style.spacing.scroll.active_background_opacity,
        &mut style.spacing.scroll.interact_background_opacity,
        &mut style.spacing.scroll.dormant_handle_opacity,
        &mut style.spacing.scroll.active_handle_opacity,
        &mut style.spacing.scroll.interact_handle_opacity,
    ] {
        *opacity = 0.0;
    }
    // A sibling of the opacities above, on the same `scroll` struct but easy to miss: egui
    // paints its own 20px edge fade at the top/bottom of every `ScrollArea` once scrolled off
    // the top, at 50% strength by default, with no scrollbar involved. It fades to
    // `ui.stack().bg_color()` — a guess at what is behind the content — and content is clipped
    // at the card's own edges here anyway (`CARD_INSET` has no top or bottom), so there is
    // nothing for it to fade. The app's own dissolves (`widgets::fade_slices`) fade the text's
    // own alpha where a line is cut, which needs no background guess.
    style.spacing.scroll.fade.strength = 0.0;
    // Menus are drawn by `widgets::menu_item`, which paints its own padding.
    style.spacing.menu_margin = egui::Margin::symmetric(4, 6);
    style.spacing.menu_spacing = 0.0;

    style.text_styles = [
        (egui::TextStyle::Heading, semibold(20.0)),
        (egui::TextStyle::Body, regular(13.0)),
        (egui::TextStyle::Button, medium(13.0)),
        (egui::TextStyle::Small, regular(11.0)),
        (egui::TextStyle::Monospace, egui::FontId::monospace(12.0)),
    ]
    .into();

    ctx.set_global_style(style);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_highlights_follow_the_panel_inset() {
        for (name, css) in custom::BUILTIN {
            let palette = custom::parse(name, css).unwrap().palette();
            if palette.glow.is_some() {
                let radius = f32::from(palette.highlight_radius().nw);
                assert_eq!(radius + CARD_INSET_X, f32::from(PANEL_RADIUS));
                assert!(radius * 2.0 <= NAV_HEIGHT);
            } else {
                assert_eq!(palette.highlight_radius(), CornerRadius::same(RADIUS));
            }
        }
    }

    #[test]
    fn afterglow_preserves_text_contrast_on_bright_covers() {
        let palette = custom::parse("Afterglow", include_str!("../themes/Afterglow.css"))
            .unwrap()
            .palette();
        let peak = 0.47;
        assert_eq!(palette.glow_strength(palette.glow.unwrap(), peak), 1.0);
        let yellow = Color32::from_rgb(210, 188, 5);
        let strength = palette.glow_strength(yellow, peak);
        assert!(strength > 0.0 && strength < 1.0);
        let light = yellow.gamma_multiply(peak * strength);
        let behind = Color32::from_rgb(
            palette.window.r() + light.r(),
            palette.window.g() + light.g(),
            palette.window.b() + light.b(),
        );
        assert!(ramp::contrast(behind, palette.secondary) >= ramp::SECONDARY_MIN_CONTRAST);
        assert!(ramp::contrast(behind, palette.dim) >= ramp::DIM_MIN_CONTRAST);
    }

    /// `Opacity::OFF` must be an identity: the default build paints exactly the colours it
    /// painted before opacity existed, for every one of the 256 values a channel can hold —
    /// not spot-checked, because `gamma_multiply(1.0)` being an identity is the whole argument
    /// for applying alpha at paint time rather than threading a flag through every call site.
    #[test]
    fn opacity_off_changes_nothing() {
        for v in 0..=255u8 {
            assert_eq!(
                Color32::from_rgb(v, v, v).gamma_multiply(1.0),
                Color32::from_rgb(v, v, v)
            );
        }
        let p = Palette::dark().with_opacity(crate::settings::Opacity::OFF);
        assert_eq!(p.window_fill(), p.window);
        assert_eq!(p.card_fill(), p.panel);
        assert!(!p.translucent());
    }

    /// Every shipped theme, opaque, is exactly what it was before opacity applied to it — the
    /// property the transparency slider exists not to disturb for anyone who leaves it at the
    /// default.
    #[test]
    fn opacity_off_is_identity_for_every_theme() {
        for (name, css) in custom::BUILTIN {
            let base = custom::parse(name, css).unwrap().palette();
            let opaque = base.with_opacity(crate::settings::Opacity::OFF);
            assert_eq!(opaque.window_fill(), base.window);
            assert_eq!(opaque.card_fill(), base.panel);
        }
    }

    /// The panels give way before the page does: at any width the window can take, with the right
    /// panel shown only where it fits, the page keeps its floor whatever widths the panels were
    /// left at — and the sidebar is either the rail or wide enough for its names.
    #[test]
    fn the_page_keeps_its_floor_while_the_panels_yield() {
        assert!(
            shell_width(true) > shell_width(false),
            "a panel open needs more room"
        );
        assert!(WINDOW_MIN_W < shell_width(false));
        for open in [false, true] {
            for screen_w in [
                WINDOW_MIN_W,
                540.0,
                shell_width(false) - 1.0,
                shell_width(false),
                shell_width(true) - 1.0,
                shell_width(true),
                1000.0,
                1100.0,
                1600.0,
                2560.0,
            ] {
                let right_open = open && right_panel_fits(screen_w);
                for sidebar in [SIDEBAR_RAIL, SIDEBAR_MIN, theme_sidebar(), SIDEBAR_MAX] {
                    let cap = (screen_w * 0.40).clamp(UPNEXT_MIN, UPNEXT_MAX);
                    let (sidebar_max, right_max) = panel_limits(screen_w, sidebar, right_open, cap);
                    assert!(sidebar_max == SIDEBAR_RAIL || sidebar_max >= SIDEBAR_MIN);
                    assert!(right_max >= UPNEXT_MIN);
                    let sidebar_w = sidebar.clamp(SIDEBAR_RAIL, sidebar_max);
                    let right_w = if right_open { right_max } else { 0.0 };
                    let page = screen_w - gutters_w(right_open) - sidebar_w - right_w;
                    assert!(
                        page >= PAGE_MIN_W - 0.5,
                        "{screen_w} wide, sidebar {sidebar}, right open {right_open}: page {page}"
                    );
                }
            }
        }
        // Roomy: the panels keep their usual ceilings.
        let (sidebar_max, right_max) = panel_limits(2560.0, 280.0, true, UPNEXT_MAX);
        assert_eq!((sidebar_max, right_max), (SIDEBAR_MAX, UPNEXT_MAX));
        // Tight: the right panel gives way first, to its floor, before the sidebar does.
        let (sidebar_max, right_max) = panel_limits(shell_width(true), 280.0, true, UPNEXT_MAX);
        assert_eq!(right_max, UPNEXT_MIN);
        assert_eq!(sidebar_max, SIDEBAR_MIN);
        // Narrower still: the right panel is not shown, then the sidebar folds to the rail.
        assert!(!right_panel_fits(shell_width(true) - 1.0));
        let (sidebar_max, _) = panel_limits(shell_width(false) - 1.0, 280.0, false, UPNEXT_MAX);
        assert_eq!(sidebar_max, SIDEBAR_RAIL);
    }

    /// A window snapped to half of a portrait 1080 screen fits, which a 760 floor did not.
    #[test]
    fn the_window_fits_half_a_portrait_screen() {
        const { assert!(WINDOW_MIN_W <= 540.0 && WINDOW_MIN_H <= 960.0) };
    }

    fn theme_sidebar() -> f32 {
        SIDEBAR_WIDTH
    }

    /// A sidebar is the rail or at least its old minimum: dragging snaps to one of the two, at
    /// the halfway point, and what is drawn while dragging agrees with what it snaps to.
    #[test]
    fn a_dragged_sidebar_snaps_to_the_rail_or_to_its_minimum() {
        assert_eq!(SIDEBAR_SNAP_AT, 100.0);
        assert_eq!(snap_sidebar_width(SIDEBAR_RAIL), SIDEBAR_RAIL);
        assert_eq!(snap_sidebar_width(90.0), SIDEBAR_RAIL);
        assert_eq!(snap_sidebar_width(SIDEBAR_SNAP_AT - 0.5), SIDEBAR_RAIL);
        assert_eq!(snap_sidebar_width(SIDEBAR_SNAP_AT), SIDEBAR_MIN);
        assert_eq!(snap_sidebar_width(136.0), SIDEBAR_MIN);
        assert_eq!(snap_sidebar_width(170.0), SIDEBAR_MIN);
        assert_eq!(snap_sidebar_width(SIDEBAR_MIN), SIDEBAR_MIN);
        assert_eq!(
            snap_sidebar_width(280.0),
            280.0,
            "a roomy sidebar is left alone"
        );
        assert_eq!(snap_sidebar_width(SIDEBAR_MAX), SIDEBAR_MAX);
        // Drawn as the rail exactly when it snaps to the rail.
        for w in [
            SIDEBAR_RAIL,
            90.0,
            99.9,
            100.0,
            136.0,
            170.0,
            200.0,
            280.0,
            400.0,
        ] {
            assert_eq!(
                sidebar_is_rail(w),
                snap_sidebar_width(w) == SIDEBAR_RAIL,
                "{w}"
            );
        }
        // And it is never snapped to something the panel cannot be.
        const { assert!(SIDEBAR_RAIL < SIDEBAR_SNAP_AT && SIDEBAR_SNAP_AT < SIDEBAR_MIN) };
    }

    /// The rail's content column holds a nav pill with its icon at the pill's own centre and a
    /// whole cover, so neither has to be moved to fit.
    #[test]
    fn the_rail_holds_a_nav_pill_and_a_cover() {
        let content = SIDEBAR_RAIL - GUTTER - 2.0 * CARD_INSET_X;
        assert_eq!(content, 48.0);
        assert!(RAIL_ART_SIZE <= content);
        assert_eq!(
            content / 2.0,
            24.0,
            "the icon's offset in a full-width nav pill"
        );
        const { assert!(RAIL_ROW_HEIGHT_COMPACT > RAIL_ART_SIZE) };
    }

    /// The glass treatment is for a see-through window only: opaque, every control fill, text
    /// tone and glass alpha is exactly what the theme says; and the further the shell thins,
    /// the more see-through a chip gets and the closer the faint text sits to the main colour.
    #[test]
    fn glass_follows_the_shell_and_leaves_an_opaque_window_alone() {
        use crate::settings::Opacity;
        for (name, css) in custom::BUILTIN {
            let base = custom::parse(name, css).unwrap().palette();
            let opaque = base.with_opacity(Opacity::OFF);
            assert_eq!(opaque.glass_alpha, 1.0);
            assert_eq!(opaque.glass(base.surface), base.surface);
            assert_eq!((opaque.dim, opaque.secondary), (base.dim, base.secondary));
            // A hover fill is what it always was on a solid window, at any strength.
            for t in [0.0, 0.3, 1.0] {
                assert_eq!(
                    opaque.glass_state(base.surface_hover, t),
                    base.surface_hover.gamma_multiply(t)
                );
            }
            // The outline follows its switch, in either mode.
            assert!(opaque.card_edge().is_some());
            assert!(opaque.with_card_outline(false).card_edge().is_none());
            let sheer = base.with_opacity(Opacity::new(1.0));
            assert!(sheer.card_edge().is_some());
            assert!(sheer.with_card_outline(false).card_edge().is_none());
            // Veiled, a hover fill is never more present than the strength asked for.
            assert!(sheer.glass_state(base.surface_hover, 1.0).a() < 255);

            let (mut last_glass, mut last_gap) = (1.0, f32::MAX);
            for sheer in [0.2, 0.5, 0.8, 1.0, Opacity::MAX] {
                let p = base.with_opacity(Opacity::new(sheer));
                assert!(
                    p.glass_alpha < last_glass,
                    "{name}: glass did not fall at {sheer}"
                );
                assert!(p.glass_alpha >= 0.399, "{name}: a chip vanishes at {sheer}");
                let gap = |c: Color32| {
                    (0..3)
                        .map(|i| (c.to_array()[i] as f32 - base.text.to_array()[i] as f32).abs())
                        .sum::<f32>()
                };
                assert!(
                    gap(p.dim) <= last_gap,
                    "{name}: dim moved away from text at {sheer}"
                );
                last_glass = p.glass_alpha;
                last_gap = gap(p.dim);
            }
        }
    }

    /// Whether the installed stack can draw a character.
    ///
    /// Not `Fonts::has_glyph`: epaint answers that by comparing the resolved face against the
    /// face it draws the replacement box with, and that face is the *emoji* face here (Inter has
    /// no `◻`, Noto Emoji does) — so it reports every emoji as missing, which is epaint's own
    /// documented false negative. A zero advance is the honest signal: a face that does not have
    /// the character measures it as nothing.
    fn can_draw(ctx: &egui::Context, c: char) -> bool {
        ctx.fonts_mut(|f| f.glyph_width(&regular(13.0), c)) > 0.0
    }

    fn fonts_ready() -> egui::Context {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        // Fonts are built during a frame, not at `set_fonts`, and the frame's atlas delta is a
        // panic if dropped unhandled.
        let mut frame = ctx.run_ui(egui::RawInput::default(), |_| {});
        frame.textures_delta.clear();
        ctx
    }

    /// An emoji written with VARIATION SELECTOR-16 takes its image's width plus a point, whatever
    /// the text face's own advance for the character — Inter's arrows are much narrower than the
    /// image, and counting the selector as a box put a wide gap after each. Invisible characters
    /// take no room.
    #[test]
    fn emoji_arrows_sit_side_by_side() {
        let ctx = fonts_ready();
        let font = medium(13.0);
        let one = crate::emoji::emoji_side(13.0) + 1.0;
        let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| {
            let w = |s: &str| crate::widgets::text_width(ui, s, &font);
            assert!((w("↖\u{FE0F}") - one).abs() < 0.01, "{}", w("↖\u{FE0F}"));
            assert!((w("↖\u{FE0F}↗\u{FE0F}↘\u{FE0F}") - 3.0 * one).abs() < 0.01);
            assert_eq!(w("\u{200D}\u{FE0E}\u{2060}"), 0.0);
            // A character wider than its image keeps its own advance.
            assert!(w("🫧\u{FE0F}") >= w("🫧"));
        });
        frame.textures_delta.clear();
    }

    /// Real playlist names from a real library. Every character has to be drawable — the
    /// alternative is not a missing emoji but a replacement box, which is how these read before
    /// Noto Emoji was bundled: egui's own emoji faces are a 2006 subset with no 🫧 in them, and
    /// no face at all covered the VARIATION SELECTOR-16 that follows half of these.
    #[test]
    fn the_font_stack_covers_the_emoji_in_playlist_names() {
        let ctx = fonts_ready();
        for name in [
            "Χάουζ 🫧",
            "🕶️",
            "↖️↗️↘️↗️",
            "Playlist 🗿",
            "Τι ακούω ενώ παίζω Forza Horizon 5",
        ] {
            // Variation selectors are zero-width by design and are covered by their own test.
            for c in name
                .chars()
                .filter(|c| !matches!(c, '\u{FE0E}' | '\u{FE0F}'))
            {
                assert!(
                    can_draw(&ctx, c),
                    "no glyph for {c:?} (U+{:04X}) in {name:?}",
                    c as u32
                );
            }
        }
    }

    /// Whatever CJK face the system carries must actually resolve the scripts it was loaded
    /// for. Skipped when the machine has none — that fallback is best-effort by design — but
    /// with one installed, kana and hangul must not come out as boxes. Windows is the case this
    /// pins: its faces are one per script, so a missing path list (the bug) renders Japanese
    /// and Korean song titles as replacement glyphs.
    #[test]
    fn the_system_cjk_font_covers_kana_and_hangul() {
        if !system_fonts()
            .iter()
            .any(|(name, _)| name.starts_with("system-cjk"))
        {
            return;
        }
        let ctx = fonts_ready();
        for c in ['あ', 'ア', '漢', '한', '글'] {
            assert!(
                can_draw(&ctx, c),
                "no glyph for {c:?} (U+{:04X}) despite a system CJK face",
                c as u32
            );
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn the_windows_font_stack_covers_international_titles_and_lyrics() {
        let ctx = fonts_ready();
        ctx.fonts_mut(|fonts| {
            for font in [regular(14.0), medium(14.0), semibold(24.0), bold(26.0)] {
                for text in ["مرحبا", "پژوهش", "گانا", "שלום", "नमस्ते", "বাংলা", "เพลง"]
                {
                    for c in text.chars() {
                        assert!(
                            fonts.has_glyph(&font, c),
                            "no glyph for {c:?} in {text:?} with {font:?}"
                        );
                    }
                }
            }
        });
    }

    /// An unassigned code point, as the negative control: without one, the coverage test above
    /// would pass even if `can_draw` always said yes.
    #[test]
    fn an_uncovered_character_is_reported_as_such() {
        let ctx = fonts_ready();
        assert!(!can_draw(&ctx, '\u{0378}'));
    }

    /// Half of these names carry a VARIATION SELECTOR-16 after the emoji, asking for the colour
    /// presentation we cannot give it. It must contribute nothing — no face covering it means a
    /// replacement box drawn after every single emoji.
    #[test]
    fn a_variation_selector_adds_no_box() {
        let ctx = fonts_ready();
        let width = |s: &str| {
            ctx.fonts_mut(|f| {
                f.layout_no_wrap(s.to_owned(), regular(13.0), egui::Color32::WHITE)
                    .rect
                    .width()
            })
        };
        assert_eq!(width("\u{1F576}\u{FE0F}"), width("\u{1F576}"));
    }
}
