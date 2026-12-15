//! Reconcile Alt releases consumed by the X11 window switcher with Fcitx XIM.
use std::time::Duration;
use winit::event::ElementState;
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use winit::window::Window;
use x11_dl::{keysym, xlib};

use super::FOCUS_INPUT_QUARANTINE_GRACE;

#[derive(Default)]
pub(super) struct PendingAltRelease(Option<KeyCode>);

impl PendingAltRelease {
    pub(super) fn observe(&mut self, key: PhysicalKey, state: ElementState, synthetic: bool) {
        let PhysicalKey::Code(alt @ (KeyCode::AltLeft | KeyCode::AltRight)) = key else {
            return;
        };
        // winit synthesizes releases on focus loss after XUnsetICFocus.
        // These reach the app but bypass XFilterEvent. A real release supersedes them.
        if state == ElementState::Released {
            if synthetic {
                self.0 = Some(alt);
            } else if self.0 == Some(alt) {
                self.0 = None;
            }
        }
    }

    pub(super) fn poll(&mut self, window: &Window, focused_for: Duration, wait: &mut Duration) {
        let Some(alt) = self.0 else { return };
        // Mutter can briefly return focus during its keyboard grab. Use the
        // existing focus grace period so the final XIM context is active.
        let delay = FOCUS_INPUT_QUARANTINE_GRACE.saturating_sub(focused_for);
        if !delay.is_zero() {
            *wait = (*wait).min(delay);
            return;
        }
        self.0 = None;
        if std::env::var("XMODIFIERS").as_deref() == Ok("@im=fcitx") {
            release_alt(window, alt);
        }
    }
}

fn release_alt(window: &Window, alt: KeyCode) {
    let (Ok(display), Ok(handle)) = (window.display_handle(), window.window_handle()) else {
        return;
    };
    let (RawDisplayHandle::Xlib(d), RawWindowHandle::Xlib(w)) = (display.as_raw(), handle.as_raw())
    else {
        return;
    };
    let (Some(ptr), Ok(x)) = (d.display, xlib::Xlib::open()) else {
        return;
    };
    let display = ptr.as_ptr().cast();
    let sym = if alt == KeyCode::AltRight {
        keysym::XK_Alt_R
    } else {
        keysym::XK_Alt_L
    };
    // SAFETY: Both Xlib handles belong to the live winit window on its event
    // thread. XQueryKeymap writes 32 bytes and the keycode is an unsigned byte.
    unsafe {
        let code = (x.XKeysymToKeycode)(display, sym.into()) as usize;
        let mut keys = [0; 32];
        if code == 0
            || (x.XQueryKeymap)(display, keys.as_mut_ptr()) == 0
            || keys[code / 8] & (1 << (code % 8)) != 0
        {
            return;
        }
        // Only filter through this window's XIM. Never inject a desktop key
        // or change the user's input mode. Zero is valid for unused XEvent fields.
        let mut event: xlib::XEvent = std::mem::zeroed();
        event.key.type_ = xlib::KeyRelease;
        event.key.display = display;
        event.key.window = w.window;
        event.key.root = (x.XDefaultRootWindow)(display);
        event.key.keycode = code as u32;
        event.key.state = xlib::Mod1Mask;
        event.key.same_screen = xlib::True;
        (x.XFilterEvent)(&mut event, w.window);
        (x.XFlush)(display);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unmatched_synthetic_alt_releases_need_repair() {
        let mut pending = PendingAltRelease::default();
        let alt = PhysicalKey::Code(KeyCode::AltLeft);
        pending.observe(alt, ElementState::Pressed, false);
        pending.observe(alt, ElementState::Released, false);
        pending.observe(
            PhysicalKey::Code(KeyCode::Tab),
            ElementState::Released,
            true,
        );
        assert_eq!(pending.0, None);
        pending.observe(alt, ElementState::Released, true);
        pending.observe(alt, ElementState::Pressed, true);
        pending.observe(
            PhysicalKey::Code(KeyCode::AltRight),
            ElementState::Released,
            false,
        );
        assert_eq!(pending.0, Some(KeyCode::AltLeft));
        pending.observe(alt, ElementState::Released, false);
        assert_eq!(pending.0, None);
    }
}
