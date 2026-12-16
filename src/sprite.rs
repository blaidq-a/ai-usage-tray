//! A provider logo the user dragged out of the flyout. It lives in its own small layered,
//! topmost, non-activating window so it can travel anywhere on screen, then flies home:
//! by parachute when released above its slot, by jetpack otherwise.
//!
//! Contract (the flyout relies on exactly this):
//! - `begin_drag` is called from the flyout's UI thread while the left button is down. The
//!   sprite takes mouse capture, follows the cursor until the button is released (Esc cancels
//!   straight into the return flight), then animates back to `home`.
//! - When the logo has landed the sprite window is destroyed and `WM_SPRITE_LANDED` is posted
//!   to `owner` (`wparam` = 0, `lparam` = 0); by then `flying_provider()` returns None.
//! - Only one sprite at a time; `begin_drag` while one is flying returns false.
//! - The window never activates, so the flyout keeps focus and stays open.

use windows_sys::Win32::Foundation::HWND;

/// Posted to the owner window when the logo is back in its slot.
pub const WM_SPRITE_LANDED: u32 = 0x8000 + 25;

/// The logo's slot in screen pixels (top-left and edge length), where it lands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpriteHome {
    pub x: i32,
    pub y: i32,
    pub size: i32,
}

/// What the sprite says while flying home, already localised by the caller.
#[derive(Clone, Debug)]
pub struct FlightLines {
    pub parachute: String,
    pub jetpack: String,
}

use crate::gfx::{self, argb, Align, BufferCanvas};
use std::f32::consts::PI;
use std::ptr;
use std::sync::{Mutex, MutexGuard, Once};
use std::time::Instant;
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP,
    HDC, HGDIOBJ,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, VK_ESCAPE, VK_LBUTTON,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, KillTimer, LoadCursorW,
    PostMessageW, RegisterClassW, SetTimer, ShowWindow, UpdateLayeredWindow, IDC_HAND,
    SW_SHOWNOACTIVATE, ULW_ALPHA, WM_CAPTURECHANGED, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

// ---------------------------------------------------------------------------------------------
// Pure flight math (unit tested below)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FlightMode {
    Parachute,
    Jetpack,
    /// Unprompted joyride from the slot and back (a click sometimes sets one off).
    Joyride,
}

pub const JOYRIDE_SECS: f32 = 2.6;
/// Waypoint joyrides travel at about this many pixels per second.
const JOYRIDE_SPEED: f32 = 1500.0;

/// Point on a Catmull-Rom curve through `pts` at `t`, moving at even speed along the way
/// (eased only at the very start and end). Exactly the first point at 0 and the last at 1.
fn waypoint_pos(pts: &[(f32, f32)], t: f32) -> (f32, f32) {
    let n = pts.len();
    if n == 0 {
        return (0.0, 0.0);
    }
    let t = t.clamp(0.0, 1.0);
    if n == 1 || t <= 0.0 {
        return pts[0];
    }
    if t >= 1.0 {
        return pts[n - 1];
    }
    // Gentle take-off and landing, constant cruise in between.
    let ramp = 0.06;
    let e = if t < ramp {
        t * t / (2.0 * ramp * (1.0 - ramp))
    } else if t > 1.0 - ramp {
        1.0 - (1.0 - t) * (1.0 - t) / (2.0 * ramp * (1.0 - ramp))
    } else {
        (t - ramp / 2.0) / (1.0 - ramp)
    };
    let seg: Vec<f32> = pts.windows(2).map(|w| ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt()).collect();
    let total: f32 = seg.iter().sum();
    let (i, u) = if total <= 0.0 {
        (0, e)
    } else {
        let mut d = e * total;
        let mut i = 0;
        while i < seg.len() - 1 && d > seg[i] {
            d -= seg[i];
            i += 1;
        }
        (i, if seg[i] > 0.0 { (d / seg[i]).clamp(0.0, 1.0) } else { 0.0 })
    };
    let p = |k: isize| pts[k.clamp(0, n as isize - 1) as usize];
    let (p0, p1, p2, p3) = (p(i as isize - 1), p(i as isize), p(i as isize + 1), p(i as isize + 2));
    let cr = |a: f32, b: f32, c: f32, d: f32| {
        0.5 * (2.0 * b + (-a + c) * u + (2.0 * a - 5.0 * b + 4.0 * c - d) * u * u + (-a + 3.0 * b - 3.0 * c + d) * u * u * u)
    };
    (cr(p0.0, p1.0, p2.0, p3.0), cr(p0.1, p1.1, p2.1, p3.1))
}

fn path_len(pts: &[(f32, f32)]) -> f32 {
    pts.windows(2).map(|w| ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt()).sum()
}

/// How the logo sweeps one screen during a grand tour.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Sweep {
    /// Around all four edges.
    Border,
    /// Big zigzag from top to bottom.
    Zigzag,
    /// Corner to corner, both diagonals.
    Cross,
}

const SWEEPS: [Sweep; 3] = [Sweep::Border, Sweep::Zigzag, Sweep::Cross];

/// Grand tour from `home`: sweeps the screen it is on, then every other screen (nearest first),
/// then comes home. `screens` are work areas (left, top, right, bottom); `picks` choose each
/// screen's sweep and direction. Every point stays inside a screen.
fn tour_points(home: (f32, f32), size: f32, screens: &[(f32, f32, f32, f32)], picks: &[u32]) -> Vec<(f32, f32)> {
    let inside = |p: (f32, f32), r: &(f32, f32, f32, f32)| p.0 >= r.0 && p.0 < r.2 && p.1 >= r.1 && p.1 < r.3;
    let fallback = (home.0 - 800.0, home.1 - 600.0, home.0 + 800.0, home.1 + 200.0);
    let here = screens.iter().copied().find(|r| inside(home, r)).unwrap_or(fallback);
    let center = |r: &(f32, f32, f32, f32)| ((r.0 + r.2) / 2.0, (r.1 + r.3) / 2.0);
    let mut order: Vec<(f32, f32, f32, f32)> = vec![here];
    let mut rest: Vec<_> = screens.iter().copied().filter(|r| *r != here).collect();
    let hc = center(&here);
    rest.sort_by(|a, b| {
        let d = |r: &(f32, f32, f32, f32)| (center(r).0 - hc.0).powi(2) + (center(r).1 - hc.1).powi(2);
        d(a).total_cmp(&d(b))
    });
    order.extend(rest);

    let mut pts = vec![home];
    for (k, r) in order.iter().enumerate() {
        let pick = picks.get(k).copied().unwrap_or(k as u32);
        let m = 3.0 * size;
        let (l, t, rt, b) = (r.0 + m, r.1 + m, (r.2 - 2.0 * m).max(r.0 + m), (r.3 - 2.0 * m).max(r.1 + m));
        let flip = pick & 8 != 0;
        let mut sweep: Vec<(f32, f32)> = match SWEEPS[(pick % 3) as usize] {
            Sweep::Border => vec![(l, t), (rt, t), (rt, b), (l, b), (l, (t + b) / 2.0)],
            Sweep::Zigzag => (0..6)
                .map(|i| {
                    let y = t + (b - t) * i as f32 / 5.0;
                    (if i % 2 == 0 { l } else { rt }, y)
                })
                .collect(),
            Sweep::Cross => vec![(l, t), (rt, b), (rt, t), (l, b), ((l + rt) / 2.0, (t + b) / 2.0)],
        };
        if flip {
            for p in &mut sweep {
                p.0 = l + rt - p.0;
            }
        }
        pts.extend(sweep);
    }
    // Back over the home screen, then down into the slot.
    let above = (home.0, (home.1 - 6.0 * size).max(here.1 + 3.0 * size));
    pts.push(above);
    pts.push(home);
    pts
}

/// Work areas of all monitors, in screen pixels.
fn monitor_work_areas() -> Vec<(f32, f32, f32, f32)> {
    use windows_sys::Win32::Foundation::{BOOL, RECT};
    use windows_sys::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HMONITOR, MONITORINFO};
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let out = &mut *(data as *mut Vec<(f32, f32, f32, f32)>);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(m, &mut mi) != 0 {
            let r = mi.rcWork;
            out.push((r.left as f32, r.top as f32, r.right as f32, r.bottom as f32));
        }
        1
    }
    let mut out: Vec<(f32, f32, f32, f32)> = Vec::new();
    unsafe { EnumDisplayMonitors(ptr::null_mut(), ptr::null(), Some(each), &mut out as *mut _ as LPARAM) };
    out
}

/// Joyride path: up and out to one side, a loop-the-loop at the top, then home. Exactly `home`
/// at t = 0 and t = 1. `swing` is +1 or -1 (which side), `size` the logo edge in pixels.
fn joyride_pos(home: (f32, f32), size: f32, swing: f32, t: f32) -> (f32, f32) {
    use std::f32::consts::PI;
    let t = t.clamp(0.0, 1.0);
    let e = t * t * (3.0 - 2.0 * t);
    let arc = (PI * e).sin();
    // A full loop around the top of the arc, faded in and out with `arc`.
    let loop_r = 1.4 * size * arc * arc;
    let a = 2.0 * PI * e * 2.0;
    (
        home.0 + swing * 5.0 * size * (2.0 * PI * e).sin() + loop_r * a.sin(),
        home.1 - 6.0 * size * arc - loop_r * (1.0 - a.cos()),
    )
}

/// Parachute when the logo was released above its slot (its bottom edge is not below the
/// slot's top), jetpack otherwise (below or beside the slot).
fn choose_mode(release_y: i32, size: i32, home_y: i32) -> FlightMode {
    if release_y + size <= home_y {
        FlightMode::Parachute
    } else {
        FlightMode::Jetpack
    }
}

/// Flight time in seconds: parachute 1.6–2.4 s, jetpack 0.9–1.4 s, longer for longer trips.
fn flight_duration(mode: FlightMode, dist: f32) -> f32 {
    let k = (dist / 1500.0).clamp(0.0, 1.0);
    match mode {
        FlightMode::Parachute => 1.6 + 0.8 * k,
        FlightMode::Jetpack => 0.9 + 0.5 * k,
        FlightMode::Joyride => JOYRIDE_SECS,
    }
}

/// Side-to-side swing of the parachute, 0 at both ends of the flight.
fn sway(t: f32) -> f32 {
    (t * 2.0 * PI * 2.25).sin() * (1.0 - t)
}

/// Position of the logo's top-left at progress `t` (0..=1). Exactly `from` at 0, `to` at 1.
fn flight_pos(mode: FlightMode, from: (f32, f32), to: (f32, f32), t: f32) -> (f32, f32) {
    let t = t.clamp(0.0, 1.0);
    match mode {
        FlightMode::Parachute => {
            let ex = t * t * (3.0 - 2.0 * t);
            let ey = 1.0 - (1.0 - t).powf(1.5);
            (
                from.0 * (1.0 - ex) + to.0 * ex + 12.0 * sway(t),
                from.1 * (1.0 - ey) + to.1 * ey,
            )
        }
        FlightMode::Joyride => to,
        FlightMode::Jetpack => {
            let e = t * t * (3.0 - 2.0 * t);
            let dx = to.0 - from.0;
            let dy = to.1 - from.1;
            let dist = (dx * dx + dy * dy).sqrt();
            let lift = (dist * 0.35).max(60.0);
            let c = ((from.0 + to.0) * 0.5, (from.1 + to.1) * 0.5 - lift);
            let a = (1.0 - e) * (1.0 - e);
            let b = 2.0 * (1.0 - e) * e;
            let d = e * e;
            (
                a * from.0 + b * c.0 + d * to.0,
                a * from.1 + b * c.1 + d * to.1,
            )
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Sprite state
// ---------------------------------------------------------------------------------------------

const TIMER_ID: usize = 0x5350;
/// Fallback tick if the vsync thread is not running (DWM off); the vsync thread drives frames.
const FRAME_MS: u32 = 33;
/// Posted by the vsync thread once per display refresh.
const WM_SPRITE_FRAME: u32 = 0x8000 + 26;

/// Window of the sprite the vsync thread is pacing (0 = stop), and whether a frame is queued.
static VSYNC_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static FRAME_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Milliseconds since `EPOCH` of the last vsync-driven frame; the fallback timer ticks when stale.
static LAST_FRAME_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

fn now_ms() -> u64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Paces frames to the display: one WM_SPRITE_FRAME per vblank, never more than one queued.
fn start_vsync(hwnd: isize) {
    use std::sync::atomic::Ordering;
    VSYNC_HWND.store(hwnd, Ordering::SeqCst);
    // A frame message queued for an earlier, destroyed sprite never arrives; don't wait for it.
    FRAME_PENDING.store(false, Ordering::SeqCst);
    LAST_FRAME_MS.store(now_ms(), Ordering::SeqCst);
    std::thread::spawn(move || {
        while VSYNC_HWND.load(Ordering::SeqCst) == hwnd {
            let waited = unsafe { windows_sys::Win32::Graphics::Dwm::DwmFlush() } >= 0;
            if !waited {
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
            if !FRAME_PENDING.swap(true, Ordering::SeqCst)
                && unsafe { PostMessageW(hwnd as _, WM_SPRITE_FRAME, 0, 0) } == 0
            {
                FRAME_PENDING.store(false, Ordering::SeqCst);
            }
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Dragging,
    Flying,
    Landed,
}

/// Window geometry around the logo (all in physical pixels, integral values).
#[derive(Clone, Copy)]
struct Layout {
    k: f32,
    s: f32,
    pad_x: i32,
    pad_top: i32,
    w: i32,
    h: i32,
}

fn layout(size: i32) -> Layout {
    let s = size as f32;
    let k = (s / 32.0).max(0.75);
    // Room for the bubble at its minimum readable size (see draw_bubble).
    let bubble_extra = (2.0 * (11.0 * k).max(12.5) - 24.0 * k).max(0.0);
    let pad_x = (130.0 * k).max(125.0).ceil() as i32;
    let pad_top = (1.7 * s + 34.0 * k + bubble_extra).ceil() as i32;
    let pad_bottom = (1.4 * s + 6.0 * k).ceil() as i32;
    Layout {
        k,
        s,
        pad_x,
        pad_top,
        w: size + 2 * pad_x,
        h: pad_top + size + pad_bottom,
    }
}

struct Sprite {
    hwnd: isize,
    owner: isize,
    icon: String,
    home: SpriteHome,
    lines: FlightLines,
    grab_off: (f32, f32),
    pos: (f32, f32),
    vel: (f32, f32),
    tilt: f32,
    phase: Phase,
    mode: FlightMode,
    /// Joyride side, +1 or -1.
    swing: f32,
    /// Waypoints of a non-loop joyride (empty: loop-the-loop).
    route: Vec<(f32, f32)>,
    from: (f32, f32),
    to: (f32, f32),
    dur: f32,
    t0: Instant,
    born: Instant,
    t: f32,
    text: String,
    lay: Layout,
    mem_dc: HDC,
    old_bmp: HGDIOBJ,
    dib: HBITMAP,
    canvas: Option<BufferCanvas>,
    rng: u32,
}

// Raw GDI handles are only ever touched from the UI thread that owns the sprite window.
unsafe impl Send for Sprite {}

impl Drop for Sprite {
    fn drop(&mut self) {
        self.canvas = None;
        unsafe {
            if !self.mem_dc.is_null() {
                if !self.old_bmp.is_null() {
                    SelectObject(self.mem_dc, self.old_bmp);
                }
                DeleteDC(self.mem_dc);
            }
            if !self.dib.is_null() {
                DeleteObject(self.dib as HGDIOBJ);
            }
        }
    }
}

impl Sprite {
    fn rand01(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x >> 8) as f32 / (1u32 << 24) as f32
    }
}

static SPRITE: Mutex<Option<Sprite>> = Mutex::new(None);
static FLYING: Mutex<Option<String>> = Mutex::new(None);
static REGISTER: Once = Once::new();

fn lock_sprite() -> MutexGuard<'static, Option<Sprite>> {
    SPRITE.lock().unwrap_or_else(|e| e.into_inner())
}

fn lock_flying() -> MutexGuard<'static, Option<String>> {
    FLYING.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------------------------

fn draw_canopy(cv: &gfx::Canvas, cx: f32, base_y: f32, r: f32, k: f32) {
    let dome = |phi: f32, v: f32| -> (f32, f32) {
        let a = v * PI / 2.0;
        (cx + r * phi * a.cos(), base_y - r * a.sin())
    };
    const STEPS: usize = 8;
    for g in 0..4 {
        let pa = -1.0 + 0.5 * g as f32;
        let pb = pa + 0.5;
        let mut pts = Vec::with_capacity(2 * STEPS + 2);
        for i in 0..=STEPS {
            pts.push(dome(pa, i as f32 / STEPS as f32));
        }
        for i in (0..=STEPS).rev() {
            pts.push(dome(pb, i as f32 / STEPS as f32));
        }
        let col = if g % 2 == 0 {
            argb(255, 235, 90, 60)
        } else {
            argb(255, 255, 226, 160)
        };
        cv.fill_polygon(&pts, col);
    }
    let mut outline = Vec::new();
    for i in 0..=STEPS {
        outline.push(dome(-1.0, i as f32 / STEPS as f32));
    }
    for i in (0..=STEPS).rev() {
        outline.push(dome(1.0, i as f32 / STEPS as f32));
    }
    cv.draw_polyline(&outline, argb(150, 120, 50, 30), 1.2 * k);
    cv.draw_line(cx - r, base_y, cx + r, base_y, argb(150, 120, 50, 30), 1.2 * k);
}

fn draw_flame(cv: &gfx::Canvas, base: (f32, f32), dir: (f32, f32), len: f32, width: f32) {
    let perp = (-dir.1, dir.0);
    let at = |along: f32, side: f32| -> (f32, f32) {
        (
            base.0 + dir.0 * along + perp.0 * side,
            base.1 + dir.1 * along + perp.1 * side,
        )
    };
    let layer = |l: f32, w: f32, col: u32| {
        let pts = [
            at(0.0, w),
            at(l * 0.45, w * 0.75),
            at(l, 0.0),
            at(l * 0.45, -w * 0.75),
            at(0.0, -w),
        ];
        cv.fill_polygon(&pts, col);
    };
    layer(len, width, argb(235, 255, 120, 20));
    layer(len * 0.68, width * 0.66, argb(240, 255, 205, 50));
    layer(len * 0.36, width * 0.34, argb(245, 255, 250, 210));
}

fn draw_bubble(cv: &gfx::Canvas, text: &str, lay: &Layout, anchor_x: f32, gap: f32) {
    if text.is_empty() {
        return;
    }
    let k = lay.k;
    // Never below a comfortable reading size, whatever the logo's size.
    let fs = (11.0 * k).max(12.5);
    let bh = (fs * 2.0).round();
    let pad = (fs * 0.9).round();
    let tw = cv.measure_text_width(text, fs, true);
    let bw = (tw + 2.0 * pad).max(30.0 * k).min(lay.w as f32 - 6.0);
    let bx = (anchor_x - bw / 2.0).clamp(3.0, (lay.w as f32 - 3.0 - bw).max(3.0));
    let by = (lay.pad_top as f32 - gap - 6.0 * k - bh).max(1.0);
    let tx = anchor_x.clamp(bx + 10.0 * k, (bx + bw - 10.0 * k).max(bx + 10.0 * k));
    let border = argb(95, 0, 0, 0);
    let fill = argb(246, 255, 255, 255);
    cv.fill_round_rect(bx - 1.0, by - 1.0, bw + 2.0, bh + 2.0, 7.0 * k, border);
    cv.fill_polygon(
        &[
            (tx - 6.0 * k, by + bh - 1.0),
            (tx + 6.0 * k, by + bh - 1.0),
            (tx, by + bh + 7.0 * k),
        ],
        border,
    );
    cv.fill_round_rect(bx, by, bw, bh, 6.0 * k, fill);
    cv.fill_polygon(
        &[
            (tx - 5.0 * k, by + bh - 0.5),
            (tx + 5.0 * k, by + bh - 0.5),
            (tx, by + bh + 5.5 * k),
        ],
        fill,
    );
    cv.draw_text(text, bx, by, bw, bh, fs, true, argb(255, 20, 20, 28), Align::Center);
}

/// Draws the current frame into the DIB and pushes it to the layered window.
fn render(st: &mut Sprite) {
    let flick = [st.rand01(), st.rand01()];
    let Some(cv) = st.canvas.as_ref() else {
        return;
    };
    let lay = st.lay;
    let s = lay.s;
    let k = lay.k;
    let fx = st.pos.0.floor();
    let fy = st.pos.1.floor();
    let lx = lay.pad_x as f32 + (st.pos.0 - fx);
    let ly = lay.pad_top as f32 + (st.pos.1 - fy);
    let cx = lx + s / 2.0;
    let cy = ly + s / 2.0;
    cv.clear(0);

    match st.phase {
        Phase::Dragging => {
            cv.fill_circle(cx + 2.0 * k, cy + 4.0 * k, s * 0.5, argb(50, 0, 0, 0));
            cv.rotate_about(cx, cy, st.tilt);
            cv.draw_icon(&st.icon, lx, ly, s);
            cv.reset_transform();
        }
        Phase::Landed => {
            cv.draw_icon(&st.icon, lx, ly, s);
        }
        Phase::Flying => match st.mode {
            FlightMode::Parachute => {
                let r = 0.85 * s;
                let base_y = ly - 0.8 * s;
                let pivot_y = base_y - r;
                cv.rotate_about(cx, pivot_y, 9.0 * sway(st.t));
                draw_canopy(cv, cx, base_y, r, k);
                let top = [-1.0f32, -0.4, 0.4, 1.0];
                let bot = [0.05f32, 0.35, 0.65, 0.95];
                for (p, b) in top.iter().zip(bot.iter()) {
                    cv.draw_line(
                        cx + r * p,
                        base_y,
                        lx + s * b,
                        ly + 1.0,
                        argb(200, 80, 70, 60),
                        1.0 * k,
                    );
                }
                cv.draw_icon(&st.icon, lx, ly, s);
                cv.reset_transform();
                draw_bubble(cv, &st.text, &lay, cx, 1.7 * s);
            }
            FlightMode::Jetpack | FlightMode::Joyride => {
                let speed = (st.vel.0 * st.vel.0 + st.vel.1 * st.vel.1).sqrt();
                let dir = if speed > 0.05 {
                    (-st.vel.0 / speed, -st.vel.1 / speed)
                } else {
                    (0.0, 1.0)
                };
                let pc = (cx + dir.0 * 0.55 * s, cy + dir.1 * 0.55 * s);
                let ph = 0.2 * s;
                cv.fill_round_rect(
                    pc.0 - ph,
                    pc.1 - ph,
                    2.0 * ph,
                    2.0 * ph,
                    0.08 * s,
                    argb(255, 110, 118, 135),
                );
                cv.fill_round_rect(
                    pc.0 - ph * 0.55,
                    pc.1 - ph * 0.55,
                    ph * 1.1,
                    ph * 1.1,
                    0.05 * s,
                    argb(255, 70, 76, 92),
                );
                let nozzle = (cx + dir.0 * 0.75 * s, cy + dir.1 * 0.75 * s);
                let power = (speed / 5.0).clamp(0.3, 1.0);
                let len = power * s * (0.6 + 0.7 * flick[0]);
                draw_flame(cv, nozzle, dir, len, 0.17 * s * (0.9 + 0.2 * flick[1]));
                cv.rotate_about(cx, cy, st.tilt);
                cv.draw_icon(&st.icon, lx, ly, s);
                cv.reset_transform();
                draw_bubble(cv, &st.text, &lay, cx, 1.35 * s);
            }
        },
    }

    unsafe {
        let pt = POINT {
            x: fx as i32 - lay.pad_x,
            y: fy as i32 - lay.pad_top,
        };
        let sz = SIZE { cx: lay.w, cy: lay.h };
        let src = POINT { x: 0, y: 0 };
        let bf = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(
            st.hwnd as _,
            ptr::null_mut(),
            &pt,
            &sz,
            st.mem_dc,
            &src,
            0,
            &bf,
            ULW_ALPHA,
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Behaviour
// ---------------------------------------------------------------------------------------------

enum After {
    Nothing,
    ReleaseCapture,
    Land(isize, isize),
}

/// Switches from dragging to the return flight (no-op in any other phase).
fn start_return(st: &mut Sprite) {
    if st.phase != Phase::Dragging {
        return;
    }
    st.from = st.pos;
    st.to = (st.home.x as f32, st.home.y as f32);
    st.mode = choose_mode(st.pos.1.round() as i32, st.home.size, st.home.y);
    let dx = st.to.0 - st.from.0;
    let dy = st.to.1 - st.from.1;
    st.dur = flight_duration(st.mode, (dx * dx + dy * dy).sqrt());
    st.text = match st.mode {
        FlightMode::Parachute => st.lines.parachute.clone(),
        FlightMode::Jetpack | FlightMode::Joyride => st.lines.jetpack.clone(),
    };
    st.t0 = Instant::now();
    st.t = 0.0;
    st.tilt = 0.0;
    st.phase = Phase::Flying;
}

fn cursor_pos() -> Option<(i32, i32)> {
    let mut pt = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut pt) } != 0 {
        Some((pt.x, pt.y))
    } else {
        None
    }
}

fn key_down(vk: u16) -> bool {
    (unsafe { GetAsyncKeyState(vk as i32) } as u16) & 0x8000 != 0
}

fn tick(hwnd: isize) {
    let mut after = After::Nothing;
    {
        let mut guard = lock_sprite();
        let Some(st) = guard.as_mut() else {
            return;
        };
        if st.hwnd != hwnd {
            return;
        }
        match st.phase {
            Phase::Dragging => {
                // The button-up / Esc normally arrive as messages; polling covers the cases where
                // they went to another window (we never take focus, so Esc goes to the flyout).
                if !key_down(VK_LBUTTON) || key_down(VK_ESCAPE) {
                    start_return(st);
                    after = After::ReleaseCapture;
                } else if let Some((x, y)) = cursor_pos() {
                    let np = (x as f32 - st.grab_off.0, y as f32 - st.grab_off.1);
                    let v = (np.0 - st.pos.0, np.1 - st.pos.1);
                    st.vel = (st.vel.0 * 0.7 + v.0 * 0.3, st.vel.1 * 0.7 + v.1 * 0.3);
                    st.pos = np;
                    let wob = 3.0 * (st.born.elapsed().as_secs_f32() * 9.0).sin();
                    st.tilt = (st.vel.0 * 1.2).clamp(-18.0, 18.0) + wob;
                }
            }
            Phase::Flying => {
                let t = (st.t0.elapsed().as_secs_f32() / st.dur).clamp(0.0, 1.0);
                let np = if st.mode == FlightMode::Joyride && !st.route.is_empty() {
                    waypoint_pos(&st.route, t)
                } else if st.mode == FlightMode::Joyride {
                    joyride_pos(st.to, st.home.size as f32, st.swing, t)
                } else {
                    flight_pos(st.mode, st.from, st.to, t)
                };
                let v = (np.0 - st.pos.0, np.1 - st.pos.1);
                st.vel = (st.vel.0 * 0.6 + v.0 * 0.4, st.vel.1 * 0.6 + v.1 * 0.4);
                st.pos = np;
                st.t = t;
                st.tilt = (st.vel.0 * 3.0).clamp(-20.0, 20.0);
                if t >= 1.0 {
                    st.pos = st.to;
                    st.phase = Phase::Landed;
                    after = After::Land(st.hwnd, st.owner);
                }
            }
            Phase::Landed => {}
        }
        render(st);
    }
    finish(after);
}

fn finish(after: After) {
    match after {
        After::Nothing => {}
        After::ReleaseCapture => unsafe {
            ReleaseCapture();
        },
        After::Land(hwnd, owner) => unsafe {
            // WM_DESTROY clears the sprite state and `flying_provider()` before the post below.
            DestroyWindow(hwnd as _);
            PostMessageW(owner as _, WM_SPRITE_LANDED, 0, 0);
        },
    }
}

fn release_requested(hwnd: isize) {
    let mut started = false;
    {
        let mut guard = lock_sprite();
        if let Some(st) = guard.as_mut() {
            if st.hwnd == hwnd && st.phase == Phase::Dragging {
                start_return(st);
                started = true;
            }
        }
    }
    if started {
        finish(After::ReleaseCapture);
    }
}

unsafe extern "system" fn sprite_wnd_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let id = hwnd as isize;
    match msg {
        WM_SPRITE_FRAME => {
            FRAME_PENDING.store(false, std::sync::atomic::Ordering::SeqCst);
            LAST_FRAME_MS.store(now_ms(), std::sync::atomic::Ordering::SeqCst);
            tick(id);
            0
        }
        WM_TIMER if wparam == TIMER_ID => {
            // Only a fallback: tick when the vsync thread is not pacing this window or its frames
            // stalled, so the sprite can never freeze in place.
            let paced = VSYNC_HWND.load(std::sync::atomic::Ordering::SeqCst) == id
                && now_ms().saturating_sub(LAST_FRAME_MS.load(std::sync::atomic::Ordering::SeqCst)) < 50;
            if !paced {
                FRAME_PENDING.store(false, std::sync::atomic::Ordering::SeqCst);
                tick(id);
            }
            0
        }
        // Frames follow the cursor on each vsync tick; drawing per mouse message doubled the work.
        WM_MOUSEMOVE => 0,
        WM_LBUTTONUP => {
            release_requested(id);
            0
        }
        WM_KEYDOWN if wparam == VK_ESCAPE as usize => {
            release_requested(id);
            0
        }
        WM_CAPTURECHANGED => {
            // Capture lost while dragging (alt-tab, another popup...): fly home. If we released it
            // ourselves the phase is already Flying and this does nothing.
            let mut guard = lock_sprite();
            if let Some(st) = guard.as_mut() {
                if st.hwnd == id {
                    start_return(st);
                }
            }
            0
        }
        WM_MOUSEACTIVATE => 3, // MA_NOACTIVATE
        WM_ERASEBKGND => 1,
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_ID);
            let _ = VSYNC_HWND.compare_exchange(
                id, 0, std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst,
            );
            let taken = {
                let mut guard = lock_sprite();
                if guard.as_ref().map(|s| s.hwnd == id).unwrap_or(false) {
                    guard.take()
                } else {
                    None
                }
            };
            if taken.is_some() {
                *lock_flying() = None;
            }
            drop(taken);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn create(
    owner: windows_sys::Win32::Foundation::HWND,
    provider_id: &str,
    icon: &str,
    grab: (i32, i32),
    home: SpriteHome,
    lines: FlightLines,
    joyride: bool,
) -> bool {
    let _ = provider_id;
    if gfx::icon_bitmap(icon).is_null() || home.size <= 0 {
        return false;
    }
    let lay = layout(home.size);

    // 32bpp top-down DIB the canvas draws into and UpdateLayeredWindow reads from.
    let screen = GetDC(ptr::null_mut());
    let mem_dc = CreateCompatibleDC(screen);
    ReleaseDC(ptr::null_mut(), screen);
    if mem_dc.is_null() {
        return false;
    }
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: lay.w,
        biHeight: -lay.h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: 0, // BI_RGB
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    let mut bits: *mut std::ffi::c_void = ptr::null_mut();
    let dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0x9E37_79B9)
        | 1;
    let now = Instant::now();
    let mut st = Sprite {
        hwnd: 0,
        owner: owner as isize,
        icon: icon.to_string(),
        home,
        lines,
        grab_off: ((grab.0 - home.x) as f32, (grab.1 - home.y) as f32),
        pos: (home.x as f32, home.y as f32),
        vel: (0.0, 0.0),
        tilt: 0.0,
        phase: Phase::Dragging,
        mode: FlightMode::Jetpack,
        swing: if seed & 2 == 0 { 1.0 } else { -1.0 },
        route: Vec::new(),
        from: (0.0, 0.0),
        to: (0.0, 0.0),
        dur: 1.0,
        t0: now,
        born: now,
        t: 0.0,
        text: String::new(),
        lay,
        mem_dc,
        old_bmp: ptr::null_mut(),
        dib,
        canvas: None,
        rng: seed,
    };
    if dib.is_null() || bits.is_null() {
        return false; // Drop releases the DC
    }
    st.old_bmp = SelectObject(mem_dc, dib as HGDIOBJ);
    st.canvas = gfx::canvas_over_pargb(lay.w, lay.h, bits as *mut u8);
    if st.canvas.is_none() {
        return false;
    }

    let hinst = GetModuleHandleW(ptr::null());
    let class_name = gfx::to_wide("AIUsageTray_SpriteClass");
    REGISTER.call_once(|| {
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(sprite_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: ptr::null_mut(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_HAND),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        RegisterClassW(&wc);
    });

    st.pos = (grab.0 as f32 - st.grab_off.0, grab.1 as f32 - st.grab_off.1);
    let hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        class_name.as_ptr(),
        ptr::null(),
        WS_POPUP,
        st.pos.0 as i32 - lay.pad_x,
        st.pos.1 as i32 - lay.pad_top,
        lay.w,
        lay.h,
        ptr::null_mut(),
        ptr::null_mut(),
        hinst,
        ptr::null(),
    );
    if hwnd.is_null() {
        return false;
    }
    st.hwnd = hwnd as isize;
    if joyride {
        let home_pt = (home.x as f32, home.y as f32);
        st.pos = home_pt;
        st.from = home_pt;
        st.to = home_pt;
        st.mode = FlightMode::Joyride;
        st.dur = JOYRIDE_SECS;
        let screens = monitor_work_areas();
        let picks: Vec<u32> = (0..screens.len().max(1)).map(|_| (st.rand01() * 1_000_000.0) as u32).collect();
        st.route = tour_points(home_pt, home.size as f32, &screens, &picks);
        if !st.route.is_empty() {
            st.dur = (path_len(&st.route) / JOYRIDE_SPEED).clamp(4.0, 25.0);
        }
        st.text = st.lines.jetpack.clone();
        st.t0 = Instant::now();
        st.phase = Phase::Flying;
    }
    render(&mut st);
    *lock_sprite() = Some(st);

    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    if !joyride {
        SetCapture(hwnd);
    }
    SetTimer(hwnd, TIMER_ID, FRAME_MS, None);
    start_vsync(hwnd as isize);
    true
}

/// Starts dragging `icon` (a `gfx::icon_bitmap` key, e.g. "claude") for `provider_id`.
/// `grab` is the cursor in screen pixels; the logo keeps its offset from the cursor.
/// Returns false when a sprite is already flying or the window could not be created.
pub fn begin_drag(owner: HWND, provider_id: &str, icon: &str, grab: (i32, i32), home: SpriteHome, lines: FlightLines) -> bool {
    if crate::providers::is_fullscreen_game_active() {
        return false;
    }
    {
        let mut f = lock_flying();
        if f.is_some() {
            return false;
        }
        *f = Some(provider_id.to_string());
    }
    let ok = unsafe { create(owner, provider_id, icon, grab, home, lines, false) };
    if !ok {
        *lock_flying() = None;
    }
    ok
}

/// Sends the logo on a short jetpack joyride from its slot and back, without a drag. Same
/// landing contract as `begin_drag` (`WM_SPRITE_LANDED`); false when one is already out.
pub fn joyride(owner: HWND, provider_id: &str, icon: &str, home: SpriteHome, lines: FlightLines) -> bool {
    if crate::providers::is_fullscreen_game_active() {
        return false;
    }
    {
        let mut f = lock_flying();
        if f.is_some() {
            return false;
        }
        *f = Some(provider_id.to_string());
    }
    let ok = unsafe { create(owner, provider_id, icon, (home.x, home.y), home, lines, true) };
    if !ok {
        *lock_flying() = None;
    }
    ok
}

/// The provider whose logo is out of its slot (dragged or flying), if any.
pub fn flying_provider() -> Option<String> {
    lock_flying().clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_choice() {
        // released well above the slot -> parachute
        assert_eq!(choose_mode(100, 32, 400), FlightMode::Parachute);
        // bottom edge exactly at the slot's top still counts as above
        assert_eq!(choose_mode(368, 32, 400), FlightMode::Parachute);
        // overlapping, below, or beside the slot -> jetpack
        assert_eq!(choose_mode(369, 32, 400), FlightMode::Jetpack);
        assert_eq!(choose_mode(400, 32, 400), FlightMode::Jetpack);
        assert_eq!(choose_mode(900, 32, 400), FlightMode::Jetpack);
    }

    #[test]
    fn grand_tour_visits_every_screen_and_comes_home() {
        let screens = [(0.0, 0.0, 1920.0, 1040.0), (1920.0, 0.0, 3840.0, 1040.0), (-1280.0, 100.0, 0.0, 1060.0)];
        let home = (1500.0, 600.0);
        for pick in [0u32, 1, 2, 8, 9, 10] {
            let pts = tour_points(home, 24.0, &screens, &[pick, pick + 1, pick + 2]);
            assert_eq!(waypoint_pos(&pts, 0.0), home);
            assert_eq!(waypoint_pos(&pts, 1.0), home);
            for r in &screens {
                let hits = pts.iter().filter(|p| p.0 >= r.0 && p.0 < r.2 && p.1 >= r.1 && p.1 < r.3).count();
                assert!(hits >= 4, "screen {r:?} barely visited ({hits}) with pick {pick}");
            }
            // Every waypoint is on some screen.
            assert!(pts.iter().all(|p| screens.iter().any(|r| p.0 >= r.0 && p.0 <= r.2 && p.1 >= r.1 && p.1 <= r.3)));
            assert!(path_len(&pts) > 5000.0);
        }
        // Single screen: still a full sweep of it.
        let one = tour_points(home, 24.0, &screens[..1], &[0]);
        assert!(path_len(&one) > 3000.0);
    }

    #[test]
    fn waypoint_speed_is_even_in_the_cruise() {
        let pts = [(0.0, 0.0), (100.0, 0.0), (1100.0, 0.0), (1200.0, 0.0)];
        let step = |t: f32| (waypoint_pos(&pts, t + 0.01).0 - waypoint_pos(&pts, t).0).abs();
        let (a, b) = (step(0.2), step(0.7));
        assert!((a - b).abs() < a * 0.25, "uneven cruise speed: {a} vs {b}");
    }

    #[test]
    fn joyride_leaves_and_returns_exactly() {
        let home = (500.0, 600.0);
        assert_eq!(joyride_pos(home, 24.0, 1.0, 0.0), home);
        let end = joyride_pos(home, 24.0, -1.0, 1.0);
        assert!((end.0 - home.0).abs() < 0.01 && (end.1 - home.1).abs() < 0.01, "{end:?}");
        let mid = joyride_pos(home, 24.0, 1.0, 0.5);
        assert!(mid.1 < home.1 - 100.0, "goes up: {mid:?}");
        // Always above the slot: it never dives into the panel.
        for i in 0..=100 {
            let p = joyride_pos(home, 24.0, 1.0, i as f32 / 100.0);
            assert!(p.1 <= home.1 + 0.01, "below slot at {i}: {p:?}");
        }
    }

    #[test]
    fn endpoints_exact() {
        let from = (1234.5, -37.25);
        let to = (88.0, 412.0);
        for mode in [FlightMode::Parachute, FlightMode::Jetpack] {
            assert_eq!(flight_pos(mode, from, to, 0.0), from);
            assert_eq!(flight_pos(mode, from, to, 1.0), to);
            assert_eq!(flight_pos(mode, from, to, 1.7), to);
            assert_eq!(flight_pos(mode, from, to, -0.3), from);
        }
    }

    #[test]
    fn jetpack_arcs_above_straight_line() {
        let from = (100.0, 800.0);
        let to = (600.0, 500.0);
        let mid = flight_pos(FlightMode::Jetpack, from, to, 0.5);
        let line_mid_y = (from.1 + to.1) / 2.0;
        assert!(mid.1 < line_mid_y - 10.0, "mid {:?} not above line {}", mid, line_mid_y);
        // also for a purely horizontal trip
        let m2 = flight_pos(FlightMode::Jetpack, (0.0, 300.0), (500.0, 300.0), 0.5);
        assert!(m2.1 < 300.0 - 10.0);
    }

    #[test]
    fn parachute_descends_toward_home() {
        let from = (300.0, 100.0);
        let to = (500.0, 600.0);
        let mut last_y = from.1;
        for i in 1..=20 {
            let p = flight_pos(FlightMode::Parachute, from, to, i as f32 / 20.0);
            assert!(p.1 >= last_y - 0.001);
            last_y = p.1;
        }
    }

    #[test]
    fn durations_within_ranges() {
        for d in [0.0f32, 10.0, 300.0, 1500.0, 99999.0] {
            let p = flight_duration(FlightMode::Parachute, d);
            let j = flight_duration(FlightMode::Jetpack, d);
            assert!((1.6..=2.4).contains(&p), "parachute {p}");
            assert!((0.9..=1.4).contains(&j), "jetpack {j}");
        }
        assert!(
            flight_duration(FlightMode::Parachute, 1000.0) > flight_duration(FlightMode::Parachute, 10.0)
        );
    }

    #[test]
    fn layout_fits_canopy_and_flame() {
        let l = layout(32);
        assert!(l.w > 32 && l.h > 32 + l.pad_top);
        assert!(l.pad_top as f32 >= 1.7 * 32.0);
    }
}
