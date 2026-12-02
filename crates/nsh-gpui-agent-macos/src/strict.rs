//! Strict native actions attached to macOS development surfaces.

use std::{
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use dispatch2::DispatchQueue;
use nsh_agent_actions::{StrictNative, TextMenu};
use nsh_core::{
    NodeId, ROOT_ID,
    desktop::WindowState,
    geometry::{Bounds, Point, Points, Size},
};
use nsh_platform_macos::{
    agent::MacNative,
    input,
    surface::Surface,
    synth, text_input,
    view::{NshView, superview},
    window,
};
use nsh_testing::agent::{Key, Native, SystemName};
use objc2::{MainThreadMarker, Message, rc::Retained};
use objc2_app_kit::{NSApplication, NSMenu, NSView, NSWindow};

/// The strict driver: upstream's ordinary macOS driver for input it did
/// not change, and buwiz's strict methods copied here against the doors.
#[doc(hidden)]
pub struct MacStrictNative {
    inner: MacNative,
    key: u64,
    target: Mutex<NodeId>,
    alive: Arc<AtomicBool>,
}

impl MacStrictNative {
    pub fn new(key: u64, alive: Arc<AtomicBool>) -> Self {
        if let Some(mtm) = MainThreadMarker::new() {
            crate::text_menu::ensure_observers(mtm);
        } else {
            DispatchQueue::main().exec_async(|| {
                if let Some(mtm) = MainThreadMarker::new() {
                    crate::text_menu::ensure_observers(mtm);
                }
            });
        }
        Self {
            inner: MacNative::new(key),
            key,
            target: Mutex::new(ROOT_ID),
            alive,
        }
    }

    fn target(&self) -> NodeId {
        *self.target.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn on_main<R: Send>(&self, f: impl FnOnce(&Rc<Surface>, &NSWindow) -> R + Send) -> Option<R> {
        self.on_window(Which::Main, f)
    }

    fn on_target<R: Send>(&self, f: impl FnOnce(&Rc<Surface>, &NSWindow) -> R + Send) -> Option<R> {
        self.on_window(Which::Target(self.target()), f)
    }

    fn on_key<R: Send>(&self, f: impl FnOnce(&Rc<Surface>, &NSWindow) -> R + Send) -> Option<R> {
        self.on_window(Which::Key, f)
    }

    fn on_window<R: Send>(
        &self,
        which: Which,
        f: impl FnOnce(&Rc<Surface>, &NSWindow) -> R + Send,
    ) -> Option<R> {
        let key = self.key;
        let mut out = None;
        let slot = &mut out;
        DispatchQueue::main().exec_sync(move || {
            let Some(surface) = Surface::with_key(key) else {
                return;
            };
            let window = match which {
                Which::Main => surface.root().ns().window(),
                Which::Target(id) => surface_windows(&surface).into_iter().find(|window| {
                    window::root_in(&surface, window).is_some_and(|root| root.id() == id)
                }),
                Which::Key => {
                    let app = NSApplication::sharedApplication(
                        MainThreadMarker::new().expect("surface calls run on the main thread"),
                    );
                    app.keyWindow()
                        .filter(|window| window::root_in(&surface, window).is_some())
                }
            };
            let Some(window) = window else {
                return;
            };
            *slot = Some(f(&surface, &window));
        });
        out
    }
}

fn on_main_thread<R: Send>(f: impl FnOnce(MainThreadMarker) -> R + Send) -> R {
    if let Some(mtm) = MainThreadMarker::new() {
        return f(mtm);
    }
    let mut out = None;
    let slot = &mut out;
    DispatchQueue::main().exec_sync(move || {
        let mtm = MainThreadMarker::new().expect("DispatchQueue::main runs on the main thread");
        *slot = Some(f(mtm));
    });
    out.expect("main queue closure always runs")
}

#[derive(Clone, Copy)]
enum Which {
    Main,
    Target(NodeId),
    Key,
}

fn find_view(root: &NshView, id: NodeId) -> Option<NshView> {
    if root.id() == id {
        return Some(root.clone());
    }
    for child in crate::text_input_probe::child_views(root) {
        if let Some(view) = find_view(&child, id) {
            return Some(view);
        }
    }
    None
}

fn target_view(surface: &Rc<Surface>, id: NodeId) -> Option<NshView> {
    crate::text_input_probe::surface_roots(surface)
        .into_iter()
        .find_map(|root| find_view(&root, id))
}

/// The windows that show this surface, by public window-to-root lookup.
fn surface_windows(surface: &Rc<Surface>) -> Vec<Retained<NSWindow>> {
    let Some(mtm) = MainThreadMarker::new() else {
        return surface.root().ns().window().into_iter().collect();
    };
    NSApplication::sharedApplication(mtm)
        .windows()
        .iter()
        .filter(|window| window::root_in(surface, window).is_some())
        .collect()
}

/// Performs the application-menu action `binding` names, as a click on
/// that item does. AppKit owns the installed menu; the action id NSH
/// stored as the item's tag disambiguates equal titles.
fn choose_application_menu(menu: &NSMenu, path: &[String], action_id: u32) -> Result<(), String> {
    let Some((label, rest)) = path.split_first() else {
        return Err("menu shortcut has an empty action path".into());
    };
    for index in 0..menu.numberOfItems() {
        let Some(item) = menu.itemAtIndex(index) else {
            continue;
        };
        if *item.title() != *objc2_foundation::NSString::from_str(label) {
            continue;
        }
        if rest.is_empty() {
            if item.tag() == action_id as isize && item.isEnabled() {
                menu.performActionForItemAtIndex(index);
                return Ok(());
            }
        } else if let Some(submenu) = item.submenu() {
            return choose_application_menu(&submenu, rest, action_id);
        }
    }
    Err(format!("the application menu has no action {label:?}"))
}

impl StrictNative for MacStrictNative {
    fn focus_known(&self) -> bool {
        true
    }

    fn supports_secondary_press(&self) -> bool {
        true
    }

    fn supports_key_modifiers(&self) -> bool {
        true
    }

    fn available(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    fn hit_at(&self, at: Point<Points>) -> Result<Option<NodeId>, String> {
        self.on_target(move |surface, window| {
            let window_point = synth::to_window(window, f64::from(at.x.0), f64::from(at.y.0));
            let hit = crate::text_input_probe::hit_test_window(window, window_point)?;
            // A surface root takes every press inside it and picks the
            // view itself, so ask it as the press would.
            let hit = match NshView::from_ns(&hit).and_then(|v| v.surface()) {
                Some(picker) => {
                    let root = nsh_platform_macos::window::root_in(&picker, window)?;
                    let local = root.ns().convertPoint_fromView(window_point, None);
                    let view = input::view_at(&root, local.x as f32, local.y as f32)?;
                    view.ns().retain()
                }
                None => hit,
            };
            // A lifted input's pad is hosted outside its view's subtree:
            // the press it takes goes to the input's editor, so the hit is
            // the input's own rather than an occlusion.
            if let Some(view) = crate::text_input_probe::pad_owner_view(surface, &hit) {
                return Some(view.id());
            }
            let mut current = Some(hit);
            while let Some(native) = current {
                if let Some(view) = NshView::from_ns(&native)
                    && std::ptr::eq::<NSView>(view.ns(), &*native)
                {
                    return Some(view.id());
                }
                current = superview(&native);
            }
            None
        })
        .ok_or_else(|| "the window is gone".to_owned())
    }

    fn focus_node(&self, id: NodeId) -> Result<(), String> {
        self.on_main(move |surface, _| {
            let view = target_view(surface, id);
            view.is_some_and(|view| {
                let Some(window) = view.ns().window() else {
                    return false;
                };
                if view.kind() == nsh_core::ViewKind::Input {
                    text_input::focus(&view);
                } else if id != ROOT_ID {
                    input::focus_control(surface, &view);
                }
                let focused = text_input::test_focused(&window) == Some(id)
                    || window.firstResponder().is_some_and(|responder| {
                        let mut current = responder
                            .downcast_ref::<NSView>()
                            .map(objc2::Message::retain);
                        while let Some(native) = current {
                            if let Some(owner) = NshView::from_ns(&native) {
                                return owner.id() == id;
                            }
                            current = superview(&native);
                        }
                        false
                    });
                if focused {
                    window.makeKeyAndOrderFront(None);
                    window.makeKeyWindow();
                }
                focused
            })
        })
        .ok_or_else(|| "the window is gone".to_owned())?
        .then_some(())
        .ok_or_else(|| format!("node {id} cannot receive native focus"))
    }

    fn app_focused(&self) -> bool {
        self.on_key(|_, window| {
            NSApplication::sharedApplication(MainThreadMarker::from(window)).isActive()
                && window.isKeyWindow()
        })
        .unwrap_or(false)
    }

    fn fire_menu_keybinding(
        &self,
        binding: &nsh_agent_actions::SemanticKeybinding,
    ) -> Result<(), String> {
        let action_id = binding
            .menu_action_id
            .ok_or("menu shortcut has no action id")?;
        let path = binding
            .menu_path
            .clone()
            .ok_or("menu shortcut has no action path")?;
        self.on_main(move |_, window| {
            let app = NSApplication::sharedApplication(MainThreadMarker::from(window));
            let menu = app
                .mainMenu()
                .ok_or("the application menu is unavailable")?;
            choose_application_menu(&menu, &path, action_id)
        })
        .ok_or_else(|| "the window is gone".to_owned())?
    }

    fn fire_keybinding(
        &self,
        binding: &nsh_agent_actions::SemanticKeybinding,
    ) -> Result<(), String> {
        let Some(id) = binding.keymap_id() else {
            return Err(nsh_agent_actions::NATIVE_KEYBINDING_UNSUPPORTED.into());
        };
        self.on_main(move |surface, _| surface.key_command(id))
            .ok_or_else(|| "the window is gone".to_owned())
    }

    fn text_menu(&self) -> Option<TextMenu> {
        if !self.available() || self.inner.system_menu_open() {
            return None;
        }
        self.on_main(|surface, window| {
            crate::text_menu::current_text_menu(surface, MainThreadMarker::from(window))
        })
        .flatten()
    }

    fn press_text_menu_item(&self, word: &str) -> Result<(), String> {
        if !self.available() {
            return Err("the window is gone".to_owned());
        }
        if self.inner.system_menu_open() {
            return Err("no text menu shows".to_owned());
        }
        let word = word.to_owned();
        self.on_main(move |surface, window| {
            crate::text_menu::press_text_menu_item(surface, MainThreadMarker::from(window), &word)
        })
        .unwrap_or_else(|| Err("the window is gone".to_owned()))
    }

    fn clipboard_generation(&self) -> Option<u64> {
        on_main_thread(crate::text_input_probe::clipboard_generation)
    }

    fn clipboard_text_is(&self, text: &str) -> Option<bool> {
        on_main_thread(move |mtm| crate::text_input_probe::clipboard_text_is(mtm, text))
    }

    fn input_selections(&self, ids: &[NodeId]) -> std::collections::HashMap<NodeId, (u32, u32)> {
        if ids.is_empty() || !self.available() {
            return std::collections::HashMap::new();
        }
        let ids = ids.to_vec();
        self.on_main(move |surface, _| crate::text_input_probe::input_selections(surface, &ids))
            .unwrap_or_default()
    }
}

impl Native for MacStrictNative {
    fn bounds(&self, id: NodeId) -> Option<Bounds<Points>> {
        self.inner.bounds(id)
    }

    fn scroll_room(&self, id: NodeId, horizontal: bool) -> Option<(Points, Points)> {
        self.inner.scroll_room(id, horizontal)
    }

    fn scroll_insets(&self, id: NodeId, horizontal: bool) -> (Points, Points) {
        self.inner.scroll_insets(id, horizontal)
    }

    fn covered(&self, id: NodeId, at: Point<Points>) -> Option<String> {
        self.inner.covered(id, at)
    }

    fn opening(&self) -> bool {
        self.inner.opening()
    }

    fn take_unanswered(&self) -> Option<String> {
        self.inner.take_unanswered()
    }

    fn try_type_text(&self, text: &str) -> Result<(), String> {
        self.inner.try_type_text(text)
    }

    fn try_key(&self, key: Key) -> Result<(), String> {
        self.inner.try_key(key)
    }

    fn target_window(&self, window: NodeId) -> Result<(), String> {
        self.inner.target_window(window)?;
        *self.target.lock().unwrap_or_else(|e| e.into_inner()) = window;
        Ok(())
    }

    fn window_state(&self, window: NodeId) -> Result<Option<WindowState>, String> {
        self.inner.window_state(window)
    }

    fn press_window_close(&self, window: NodeId) -> Result<(), String> {
        self.inner.press_window_close(window)
    }

    fn window_screenshot(&self, window: NodeId) -> Result<Vec<u8>, String> {
        self.inner.window_screenshot(window)
    }

    fn text_bounds(&self, text: NodeId, start: u32, end: u32) -> Option<Bounds<Points>> {
        self.inner.text_bounds(text, start, end)
    }

    fn viewport(&self) -> Size<Points> {
        self.inner.viewport()
    }

    fn press(&self, at: Point<Points>) {
        self.inner.press(at);
    }

    fn long_press(&self, at: Point<Points>, hold: Duration) {
        self.inner.long_press(at, hold);
    }

    fn scroll(&self, at: Point<Points>, delta: Point<Points>) {
        self.inner.scroll(at, delta);
    }

    fn drag(
        &self,
        from: Point<Points>,
        to: Point<Points>,
        options: nsh_testing::DragOptions,
    ) -> Result<(), String> {
        self.inner.drag(from, to, options)
    }

    fn mouse(&self) -> bool {
        self.inner.mouse()
    }

    fn hover(&self, at: Point<Points>) -> Result<(), String> {
        self.inner.hover(at)
    }

    fn right_click(&self, at: Point<Points>) -> Result<(), String> {
        self.inner.right_click(at)
    }

    fn focused(&self) -> Option<NodeId> {
        self.inner.focused()
    }

    fn paste(&self, content: &nsh_core::PasteEvent) -> Result<(), String> {
        self.inner.paste(content)
    }

    fn compose(&self, text: &str) -> Result<(), String> {
        self.inner.compose(text)
    }

    fn choose_menu_item(&self, path: &[String]) -> Result<(), String> {
        self.inner.choose_menu_item(path)
    }

    fn close_menu(&self) -> Result<(), String> {
        match self.inner.close_menu() {
            Ok(()) => Ok(()),
            Err(err) => self
                .on_main(|surface, window| {
                    crate::text_menu::close_text_menu(surface, MainThreadMarker::from(window))
                })
                .unwrap_or(Err(err)),
        }
    }

    fn system_menu_open(&self) -> bool {
        self.inner.system_menu_open()
    }

    fn system_control(&self, name: SystemName<'_>) -> Option<Bounds<Points>> {
        self.inner.system_control(name)
    }

    fn press_keys(&self, keys: &str) -> Result<(), String> {
        self.inner.press_keys(keys)
    }

    fn drag_and_hold(
        &self,
        from: Point<Points>,
        to: Point<Points>,
        options: nsh_testing::DragOptions,
    ) -> Result<(), String> {
        self.inner.drag_and_hold(from, to, options)
    }

    fn drop_files(&self, at: Point<Points>, uris: Vec<String>) -> Result<(), String> {
        self.inner.drop_files(at, uris)
    }

    fn drop_at(&self, at: Point<Points>) -> Result<(), String> {
        self.inner.drop_at(at)
    }

    fn hold_keys(&self, keys: &str, down: bool) -> Result<(), String> {
        self.inner.hold_keys(keys, down)
    }

    fn type_text(&self, text: &str) {
        self.inner.type_text(text);
    }

    fn key(&self, key: Key) {
        self.inner.key(key);
    }

    fn input_text(&self, id: NodeId) -> Option<String> {
        self.inner.input_text(id)
    }

    fn back(&self) -> Result<(), String> {
        // Escape, as a user goes back: in a focused field it only leaves
        // it, so then once more. The field is the one in the window the
        // keys go to; its window is where the pointer last was.
        self.on_key(|surface, window| {
            if text_input::editing_in(&input::root_in(surface, window)) {
                crate::synth::key(surface, window, "Escape");
            }
            crate::synth::key(surface, window, "Escape");
        })
        .ok_or_else(|| "the window is gone".to_owned())
    }

    fn forward(&self) -> Result<(), String> {
        self.inner.forward()
    }

    fn answer_dialog(&self, button: Option<&str>) -> Result<(), String> {
        self.inner.answer_dialog(button)
    }

    fn animating(&self) -> bool {
        self.inner.animating()
    }

    fn screenshot(&self) -> Result<Vec<u8>, String> {
        self.inner.screenshot()
    }

    fn resize(&self, width: Points, height: Points) -> Result<(), String> {
        self.inner.resize(width, height)
    }

    fn set_dark(&self, dark: bool) -> Result<(), String> {
        self.inner.set_dark(dark)
    }

    fn quit(&self) {
        self.inner.quit();
    }
}
