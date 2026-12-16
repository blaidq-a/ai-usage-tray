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

/// Starts dragging `icon` (a `gfx::icon_bitmap` key, e.g. "claude") for `provider_id`.
/// `grab` is the cursor in screen pixels; the logo keeps its offset from the cursor.
/// Returns false when a sprite is already flying or the window could not be created.
pub fn begin_drag(owner: HWND, provider_id: &str, icon: &str, grab: (i32, i32), home: SpriteHome, lines: FlightLines) -> bool {
    let _ = (owner, provider_id, icon, grab, home, lines);
    false
}

/// The provider whose logo is out of its slot (dragged or flying), if any.
pub fn flying_provider() -> Option<String> {
    None
}
