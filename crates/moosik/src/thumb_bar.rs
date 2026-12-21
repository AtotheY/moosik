//! The buttons under Moosik's taskbar preview on Windows: like, previous, play/pause, next.
//!
//! Explorer sends `TaskbarButtonCreated` once the window's taskbar button exists, and again after
//! Explorer restarts. Buttons can only be added after that, and only once per taskbar button, so
//! a failed early add is retried on that message. Clicks arrive as `WM_COMMAND` on the window
//! procedure; a subclass queues the matching media event and wakes the UI, and `App::poll_media`
//! handles it like a media key. The window procedure runs on the thread that owns the window,
//! which is also the thread `App::logic` runs on, so the shell objects live in a thread local.

use std::cell::RefCell;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{
    DefSubclassProc, ITaskbarList3, SetWindowSubclass, THB_FLAGS, THB_ICON, THB_TOOLTIP,
    THBF_DISABLED, THBF_ENABLED, THBN_CLICKED, THUMBBUTTON, TaskbarList,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, CreateIcon, DestroyIcon, HICON, MSGFLT_ALLOW,
    RegisterWindowMessageW, WM_COMMAND, WM_SETTINGCHANGE,
};
use windows::core::{PCWSTR, w};

const SUBCLASS_ID: usize = 2;
const LIKE: u32 = 0;
const PREVIOUS: u32 = 1;
const PLAY_PAUSE: u32 = 2;
const NEXT: u32 = 3;
const ICON_POINTS: f32 = 16.0;

const HEART: &[u8] = include_bytes!("../../../assets/icons/heart.svg");
const HEART_FILLED: &[u8] = include_bytes!("../../../assets/icons/heart-filled.svg");
const SKIP_BACK: &[u8] = include_bytes!("../../../assets/icons/skip-back-filled.svg");
const PLAY: &[u8] = include_bytes!("../../../assets/icons/play-filled.svg");
const PAUSE: &[u8] = include_bytes!("../../../assets/icons/pause-filled.svg");
const SKIP_FORWARD: &[u8] = include_bytes!("../../../assets/icons/skip-forward-filled.svg");

static CLICKS: Mutex<Vec<Click>> = Mutex::new(Vec::new());
static CTX: OnceLock<egui::Context> = OnceLock::new();

thread_local! {
    static BAR: RefCell<Option<Bar>> = const { RefCell::new(None) };
}

/// A button press, handled by `App::poll_media`.
pub(crate) enum Click {
    Media(playwire::Event),
    Like,
}

/// What the buttons show.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct State {
    pub playing: bool,
    pub can_previous: bool,
    pub can_next: bool,
    /// Whether the current track is liked; `None` with no track.
    pub liked: Option<bool>,
}

struct Icons {
    like: HICON,
    unlike: HICON,
    previous: HICON,
    play: HICON,
    pause: HICON,
    next: HICON,
}

impl Drop for Icons {
    fn drop(&mut self) {
        for icon in [
            self.like,
            self.unlike,
            self.previous,
            self.play,
            self.pause,
            self.next,
        ] {
            let _ = unsafe { DestroyIcon(icon) };
        }
    }
}

struct Bar {
    hwnd: HWND,
    created_message: u32,
    taskbar: Option<ITaskbarList3>,
    added: bool,
    icons: Option<Icons>,
    size: u32,
    light: bool,
    state: State,
}

/// Hook the window up. Call once, on the thread that owns the window.
pub(crate) fn attach(ctx: &egui::Context, hwnd: Option<u64>) {
    let Some(hwnd) = hwnd else { return };
    let _ = CTX.set(ctx.clone());
    let hwnd = HWND(hwnd as *mut _);
    let created_message = unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) };
    unsafe {
        // An elevated process otherwise never hears from Explorer, which runs unelevated.
        let _ = ChangeWindowMessageFilterEx(hwnd, created_message, MSGFLT_ALLOW, None);
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_COMMAND, MSGFLT_ALLOW, None);
    }
    BAR.with_borrow_mut(|bar| {
        *bar = Some(Bar {
            hwnd,
            created_message,
            taskbar: None,
            added: false,
            icons: None,
            size: ICON_POINTS as u32,
            light: light_theme(),
            state: State::default(),
        });
    });
    unsafe {
        let _ = SetWindowSubclass(hwnd, Some(subclass), SUBCLASS_ID, 0);
    }
}

/// Mirror the transport. Cheap to call every frame: the shell is only told about changes.
pub(crate) fn set_state(state: State, pixels_per_point: f32) {
    let size = (ICON_POINTS * pixels_per_point).round().max(1.0) as u32;
    BAR.with(|cell| {
        let Ok(mut bar) = cell.try_borrow_mut() else {
            return;
        };
        let Some(bar) = bar.as_mut() else { return };
        if bar.added && bar.state == state && bar.size == size {
            return;
        }
        if bar.size != size {
            bar.size = size;
            bar.icons = None;
        }
        bar.state = state;
        bar.sync();
    });
}

/// Take every button click since the last call.
pub(crate) fn drain() -> Vec<Click> {
    CLICKS
        .lock()
        .map(|mut clicks| std::mem::take(&mut *clicks))
        .unwrap_or_default()
}

impl Bar {
    fn sync(&mut self) {
        if self.taskbar.is_none() {
            self.taskbar = unsafe {
                CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
                    .and_then(|taskbar| taskbar.HrInit().map(|()| taskbar))
                    .inspect_err(|error| tracing::debug!(%error, "thumb bar: no taskbar list"))
                    .ok()
            };
        }
        let Some(taskbar) = self.taskbar.clone() else {
            return;
        };
        let stale = if self.icons.is_none() {
            match Icons::render(self.size, self.light) {
                Some(icons) => self.icons.replace(icons),
                None => return,
            }
        } else {
            None
        };
        let Some(icons) = &self.icons else { return };
        let buttons = buttons(icons, self.state);
        let result = unsafe {
            if self.added {
                taskbar.ThumbBarUpdateButtons(self.hwnd, &buttons)
            } else {
                taskbar.ThumbBarAddButtons(self.hwnd, &buttons)
            }
        };
        match result {
            Ok(()) => self.added = true,
            // Before Explorer has made the taskbar button; `TaskbarButtonCreated` retries.
            Err(error) => tracing::debug!(%error, added = self.added, "thumb bar: not applied"),
        }
        drop(stale);
    }
}

fn buttons(icons: &Icons, state: State) -> [THUMBBUTTON; 4] {
    let (play_icon, play_tip) = if state.playing {
        (icons.pause, "Pause")
    } else {
        (icons.play, "Play")
    };
    let (like_icon, like_tip) = if state.liked == Some(true) {
        (icons.unlike, "Remove from Liked Songs")
    } else {
        (icons.like, "Add to Liked Songs")
    };
    [
        button(LIKE, like_icon, like_tip, state.liked.is_some()),
        button(PREVIOUS, icons.previous, "Previous", state.can_previous),
        button(PLAY_PAUSE, play_icon, play_tip, true),
        button(NEXT, icons.next, "Next", state.can_next),
    ]
}

fn button(id: u32, icon: HICON, tip: &str, enabled: bool) -> THUMBBUTTON {
    let mut button = THUMBBUTTON {
        dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS,
        iId: id,
        hIcon: icon,
        dwFlags: if enabled { THBF_ENABLED } else { THBF_DISABLED },
        ..Default::default()
    };
    for (slot, unit) in button.szTip.iter_mut().zip(tip.encode_utf16()) {
        *slot = unit;
    }
    button
}

impl Icons {
    fn render(size: u32, light: bool) -> Option<Self> {
        let color = if light { [0x1f, 0x1f, 0x1f] } else { [0xff; 3] };
        let one = |svg| icon(svg, size, color);
        Some(Self {
            like: one(HEART)?,
            unlike: one(HEART_FILLED)?,
            previous: one(SKIP_BACK)?,
            play: one(PLAY)?,
            pause: one(PAUSE)?,
            next: one(SKIP_FORWARD)?,
        })
    }
}

/// One single-color icon at `size` pixels, from a Lucide SVG.
fn icon(svg: &[u8], size: u32, [r, g, b]: [u8; 3]) -> Option<HICON> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_data(svg, &usvg::Options::default()).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(size, size)?;
    let scale = size as f32 / tree.size().width();
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let bgra: Vec<u8> = pixmap
        .pixels()
        .iter()
        .flat_map(|pixel| [b, g, r, pixel.alpha()])
        .collect();
    // With 32-bit color, the alpha channel is the mask; the AND plane is only required to exist.
    let mask = vec![0u8; size.div_ceil(16) as usize * 2 * size as usize];
    unsafe {
        CreateIcon(
            None,
            size as i32,
            size as i32,
            1,
            32,
            mask.as_ptr(),
            bgra.as_ptr(),
        )
    }
    .inspect_err(|error| tracing::debug!(%error, "thumb bar: could not create an icon"))
    .ok()
}

/// Whether the taskbar, and with it the preview flyout, uses the light theme.
fn light_theme() -> bool {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let mut value = 0u32;
    let mut len = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            windows_sys::w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            windows_sys::w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut value).cast(),
            &mut len,
        )
    };
    status == 0 && value == 1
}

fn click(id: u32) {
    let click = match id {
        LIKE => Click::Like,
        PREVIOUS => Click::Media(playwire::Event::Previous),
        PLAY_PAUSE => Click::Media(playwire::Event::PlayPause),
        NEXT => Click::Media(playwire::Event::Next),
        _ => return,
    };
    if let Ok(mut clicks) = CLICKS.lock() {
        clicks.push(click);
    }
    if let Some(ctx) = CTX.get() {
        ctx.request_repaint();
    }
}

fn on_theme_change() {
    let light = light_theme();
    BAR.with(|cell| {
        if let Ok(mut bar) = cell.try_borrow_mut()
            && let Some(bar) = bar.as_mut()
            && bar.light != light
        {
            bar.light = light;
            bar.icons = None;
            if bar.added {
                bar.sync();
            }
        }
    });
}

fn on_button_created() {
    BAR.with(|cell| {
        if let Ok(mut bar) = cell.try_borrow_mut()
            && let Some(bar) = bar.as_mut()
        {
            bar.added = false;
            bar.taskbar = None;
            bar.sync();
        }
    });
}

fn is_color_set_change(lparam: LPARAM) -> bool {
    if lparam.0 == 0 {
        return false;
    }
    let name = PCWSTR(lparam.0 as *const u16);
    unsafe { name.to_string() }.is_ok_and(|name| name == "ImmersiveColorSet")
}

unsafe extern "system" fn subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    let created = BAR.with(|cell| {
        cell.try_borrow()
            .ok()
            .and_then(|bar| bar.as_ref().map(|bar| bar.created_message))
    });
    if created == Some(msg) {
        on_button_created();
    } else if msg == WM_COMMAND && (wparam.0 >> 16) as u32 & 0xffff == THBN_CLICKED {
        click((wparam.0 & 0xffff) as u32);
        return LRESULT(0);
    } else if msg == WM_SETTINGCHANGE && is_color_set_change(lparam) {
        on_theme_change();
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}
