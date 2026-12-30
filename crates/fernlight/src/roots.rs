//! What reactor does not reach in a window: the side buttons of a mouse, the pointer over the picture, and whether a menu is
//! open. All of it starts from an element that has the focus, because that is the only one WinUI tells the app about.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use fernlight_core::storage::log;
use windows::Foundation::{IClosable, PropertyValue};
use windows::Win32::Foundation::HWND;
use windows_collections::IMap;
use windows_core::{EventRevoker, HSTRING, IInspectable, Interface, Ref, Result, Weak};

use crate::winui::*;

/// What happens in a window.
#[derive(Clone, PartialEq, Eq)]
pub enum Happened {
    /// It is known from now on.
    Known,
    SideBack,
    SideForward,
    /// Enter or the button of a search box, with the text that stands there while it is empty, and the one that is in it.
    Searched(String, String),
}

type Listener = Rc<dyn Fn(Happened)>;

thread_local! {
    static WATCH: RefCell<Option<EventRevoker>> = const { RefCell::new(None) };
    static LISTENERS: RefCell<HashMap<u64, Listener>> = RefCell::default();
    static ROOTS: RefCell<HashMap<u64, XamlRoot>> = RefCell::default();
    static PRESSES: RefCell<HashMap<u64, EventRevoker>> = RefCell::default();
    static BOXES: RefCell<Vec<(Weak<IAutoSuggestBox>, EventRevoker)>> = const { RefCell::new(Vec::new()) };
}

fn id(window: HWND) -> u64 {
    window.0 as u64
}

/// Listens to a window until `detach`.
pub fn attach(window: HWND, listener: impl Fn(Happened) + 'static) {
    let listener: Listener = Rc::new(listener);
    LISTENERS.with_borrow_mut(|all| all.insert(id(window), listener.clone()));
    if ROOTS.with_borrow(|roots| roots.contains_key(&id(window))) {
        listener(Happened::Known);
    }
}

pub fn detach(window: HWND) {
    LISTENERS.with_borrow_mut(|all| all.remove(&id(window)));
    ROOTS.with_borrow_mut(|all| all.remove(&id(window)));
    PRESSES.with_borrow_mut(|all| drop(all.remove(&id(window))));
}

/// Has to run once, before the first window gets the focus.
pub fn start() {
    let watch = FocusManager::GotFocus(|_, args: Ref<FocusManagerGotFocusEventArgs>| {
        let Some(args) = args.as_ref() else { return };
        // Text inside a paragraph can have the focus as well, and is no element.
        if let Ok(element) = args.NewFocusedElement().and_then(|e| e.cast::<UIElement>()) {
            note(&element).unwrap_or_else(log);
        }
    });
    match watch {
        Ok(watch) => WATCH.set(Some(watch)),
        Err(error) => log(error),
    }
}

fn note(element: &UIElement) -> Result<()> {
    let root = element.XamlRoot()?;
    let window = root.cast::<IXamlRoot2>()?.ContentIslandEnvironment()?.AppWindowId()?.value;
    hear_searches(element, window)?;
    if ROOTS.with_borrow(|roots| roots.contains_key(&window)) {
        return Ok(());
    }
    let content = root.Content()?;
    ROOTS.with_borrow_mut(|roots| roots.insert(window, root));
    let pressed = content.PointerPressed(move |_, args: Ref<PointerRoutedEventArgs>| {
        let Some(args) = args.as_ref() else { return };
        let kind = args.GetCurrentPoint(None).and_then(|p| p.Properties()).and_then(|p| p.PointerUpdateKind());
        let happened = match kind {
            Ok(PointerUpdateKind::XButton1Pressed) => Happened::SideBack,
            Ok(PointerUpdateKind::XButton2Pressed) => Happened::SideForward,
            _ => return,
        };
        args.SetHandled(true).ok();
        tell(window, happened);
    })?;
    PRESSES.with_borrow_mut(|all| all.insert(window, pressed));
    tell(window, Happened::Known);
    Ok(())
}

/// Reactor does not tell when the user wants to search. What has the focus is inside of the search box.
fn hear_searches(element: &UIElement, window: u64) -> Result<()> {
    const DEPTH: usize = 6;
    let mut at: DependencyObject = element.cast()?;
    for _ in 0..DEPTH {
        if let Ok(found) = at.cast::<IAutoSuggestBox>() {
            let known = BOXES.with_borrow_mut(|boxes| {
                boxes.retain(|(b, _)| b.upgrade().is_some());
                boxes.iter().any(|(b, _)| b.upgrade().is_some_and(|b| b == found))
            });
            if !known {
                let name = found.PlaceholderText()?;
                let heard = found.QuerySubmitted(move |_, args| {
                    if let Some(text) = args.as_ref().and_then(|a| a.QueryText().ok()) {
                        tell(window, Happened::Searched(name.clone(), text));
                    }
                })?;
                let found = found.downgrade()?;
                BOXES.with_borrow_mut(|boxes| boxes.push((found, heard)));
            }
            break;
        }
        let Ok(parent) = VisualTreeHelper::GetParent(&at) else { break };
        at = parent;
    }
    Ok(())
}

fn tell(window: u64, happened: Happened) {
    let listener = LISTENERS.with_borrow(|all| all.get(&window).cloned());
    if let Some(listener) = listener {
        listener(happened);
    }
}

fn root(window: HWND) -> Option<XamlRoot> {
    ROOTS.with_borrow(|roots| roots.get(&id(window)).cloned())
}

/// A menu or a panel is open over the window.
pub fn has_flyout(window: HWND) -> bool {
    let Some(root) = root(window) else { return false };
    let Ok(popups) = VisualTreeHelper::GetOpenPopupsForXamlRoot(&root) else { return false };
    popups.into_iter().any(|popup| popup.Child().is_ok_and(|child| child.cast::<IToolTip>().is_err()))
}

fn focused(window: HWND) -> Option<IInspectable> {
    FocusManager::GetFocusedElementWithRoot(&root(window)?).ok()
}

pub fn is_on_button(window: HWND) -> bool {
    focused(window).is_some_and(|e| e.cast::<IButtonBase>().is_ok())
}

/// A button was reached with the Tab key, and not only clicked.
pub fn is_on_button_by_key(window: HWND) -> bool {
    is_on_button(window) && focused(window).and_then(|e| e.cast::<UIElement>().ok()?.FocusState().ok()) == Some(FocusState::Keyboard)
}

/// WinUI has no empty pointer, but shows nothing for one that has been closed.
pub fn hide_pointer(window: HWND, hidden: bool) {
    let set = || -> Result<()> {
        let Some(root) = root(window) else { return Ok(()) };
        let element = root.Content()?.cast::<IUIElementProtected>()?;
        if !hidden {
            return element.SetProtectedCursor(None);
        }
        let cursor = InputSystemCursor::Create(InputSystemCursorShape::Arrow)?;
        cursor.cast::<IClosable>()?.Close()?;
        element.SetProtectedCursor(&cursor)
    };
    set().unwrap_or_else(log);
}

/// Changes brushes that controls look up when they are made.
pub fn set_brushes(window: HWND, brushes: &[(&str, u32)]) {
    let set = || -> Result<()> {
        let Some(root) = root(window) else { return Ok(()) };
        let element = root.Content()?.cast::<IFrameworkElement>()?;
        let resources: IMap<IInspectable, IInspectable> = element.Resources()?.cast()?;
        for (name, color) in brushes {
            let [a, r, g, b] = color.to_be_bytes();
            let brush = SolidColorBrush::CreateInstanceWithColor(Color { a, r, g, b })?;
            resources.Insert(&PropertyValue::CreateString(&HSTRING::from(*name))?, &brush.cast::<IInspectable>()?)?;
        }
        Ok(())
    };
    set().unwrap_or_else(log);
}

/// Hides the number above the thumb of sliders with this step, which would be one that means nothing to the user.
pub fn hide_slider_tips(window: HWND, step: f64) {
    each(window, &|element| {
        if let Ok(slider) = element.cast::<ISlider>()
            && slider.StepFrequency().is_ok_and(|s| s == step)
        {
            slider.SetIsThumbToolTipEnabled(false).ok();
        }
    });
}

fn each(window: HWND, visit: &impl Fn(&DependencyObject)) {
    fn walk(element: &DependencyObject, visit: &impl Fn(&DependencyObject)) {
        visit(element);
        for at in 0..VisualTreeHelper::GetChildrenCount(element).unwrap_or(0) {
            if let Ok(child) = VisualTreeHelper::GetChild(element, at) {
                walk(&child, visit);
            }
        }
    }
    if let Some(content) = root(window).and_then(|r| r.Content().ok()?.cast::<DependencyObject>().ok()) {
        walk(&content, visit);
    }
}

/// Moves the focus to the nearest control in a direction, as the arrow keys of a remote control would.
pub fn move_focus(window: HWND, direction: FocusNavigationDirection) {
    let go = || -> Result<()> {
        let Some(root) = root(window) else { return Ok(()) };
        let content = root.Content()?;
        let options = FindNextElementOptions::new()?;
        options.SetSearchRoot(&content)?;
        let next = match FocusManager::FindNextElementWithOptions(direction, &options) {
            Ok(next) => next,
            Err(_) => FocusManager::FindFirstFocusableElement(&content)?,
        };
        FocusManager::TryFocusAsync(&next, FocusState::Keyboard).map(drop)
    };
    go().ok();
}

/// Lets the wheel scroll the page while the mouse is over a row that scrolls sideways.
pub fn free_wheel(window: HWND) {
    each(window, &|element| {
        if let Ok(view) = element.cast::<IScrollView>()
            && view.ContentOrientation().is_ok_and(|o| o == ScrollingContentOrientation::Horizontal)
        {
            view.SetIgnoredInputKinds(ScrollingInputKinds::MouseWheel).ok();
        }
    });
}
