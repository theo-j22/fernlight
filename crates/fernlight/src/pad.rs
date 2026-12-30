//! Tells the window in front what is pressed on a game controller.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use windows::Gaming::Input::{Gamepad, GamepadButtons};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, KillTimer, SetTimer};

use crate::services::settings;

/// Windows has no events for this, so it is asked many times a second, but only while a controller is there.
const INTERVAL: u32 = 40;
const SEARCH: u32 = 2000;
const FIRST_REPEAT: Duration = Duration::from_millis(400);
const REPEAT: Duration = Duration::from_millis(120);
const STICK_LIMIT: f64 = 0.6;
const DIRECTIONS: u32 = GamepadButtons::DPadUp.0 | GamepadButtons::DPadDown.0 | GamepadButtons::DPadLeft.0 | GamepadButtons::DPadRight.0;

type Pressed = Rc<dyn Fn(GamepadButtons)>;

thread_local! {
    static WINDOWS: RefCell<HashMap<isize, Pressed>> = RefCell::default();
    static TIMER: Cell<(usize, u32)> = const { Cell::new((0, 0)) };
    static BEFORE: Cell<u32> = const { Cell::new(0) };
    static REPEAT_AT: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Calls back with one button at a time. Directions repeat while they are held.
pub fn attach(window: HWND, pressed: impl Fn(GamepadButtons) + 'static) {
    WINDOWS.with_borrow_mut(|all| all.insert(window.0 as isize, Rc::new(pressed)));
    if TIMER.get().0 == 0 {
        set_timer(SEARCH);
    }
}

pub fn detach(window: HWND) {
    WINDOWS.with_borrow_mut(|all| all.remove(&(window.0 as isize)));
}

/// WinUI may turn the same press into a key, which would count twice.
pub fn is_pad_key(key: u32) -> bool {
    (195..=218).contains(&key)
}

fn set_timer(interval: u32) {
    let (old, present) = TIMER.get();
    if present == interval {
        return;
    }
    // SAFETY: the timer calls a function that stays, on this thread.
    unsafe {
        if old != 0 {
            KillTimer(None, old).ok();
        }
        TIMER.set((SetTimer(None, 0, interval, Some(tick)), interval));
    }
}

unsafe extern "system" fn tick(_: HWND, _: u32, _: usize, _: u32) {
    let pads: Vec<Gamepad> = Gamepad::Gamepads().map(|all| all.into_iter().collect()).unwrap_or_default();
    set_timer(if pads.is_empty() { SEARCH } else { INTERVAL });
    if !pads.is_empty() {
        look(&pads);
    }
}

fn look(pads: &[Gamepad]) {
    // SAFETY: this only asks.
    let front = unsafe { GetForegroundWindow() };
    let pressed = WINDOWS.with_borrow(|all| all.get(&(front.0 as isize)).cloned());
    let Some(pressed) = pressed.filter(|_| settings().gamepad) else {
        // What is held while another window is in front is not for this one afterwards.
        BEFORE.set(u32::MAX);
        return;
    };
    let mut held = 0;
    for now in pads.iter().filter_map(|pad| pad.GetCurrentReading().ok()) {
        held |= now.Buttons.0;
        for (over, button) in [
            (now.LeftThumbstickY > STICK_LIMIT, GamepadButtons::DPadUp),
            (now.LeftThumbstickY < -STICK_LIMIT, GamepadButtons::DPadDown),
            (now.LeftThumbstickX < -STICK_LIMIT, GamepadButtons::DPadLeft),
            (now.LeftThumbstickX > STICK_LIMIT, GamepadButtons::DPadRight),
        ] {
            if over {
                held |= button.0;
            }
        }
    }
    let mut fresh = held & !BEFORE.get();
    let now = Instant::now();
    if fresh & DIRECTIONS != 0 {
        REPEAT_AT.set(Some(now + FIRST_REPEAT));
    } else if held & DIRECTIONS != 0 && REPEAT_AT.get().is_none_or(|at| now >= at) {
        fresh |= held & DIRECTIONS;
        REPEAT_AT.set(Some(now + REPEAT));
    }
    BEFORE.set(held);
    for bit in (0..u32::BITS).map(|b| 1 << b).filter(|bit| fresh & bit != 0) {
        pressed(GamepadButtons(bit));
    }
}
