//! iOS Simulator attachment for a development host.
//!
//! Call [`install`] before the host opens any development surfaces. The host
//! must link this crate with feature `ios` and the same NSH as the app.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use nsh_agent_actions::{Agent, NATIVE_KEYBINDING_UNSUPPORTED, SemanticKeybinding, StrictNative};
use nsh_core::{
    NodeId,
    geometry::{Bounds, Point, Points, Size},
};
use nsh_platform_ios::dev::DevelopmentSurface;
use nsh_testing::agent::{Key, Model, Native, OpenedSurface, SurfaceAttachment, SystemName};
use objc2::{
    Message, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObjectProtocol},
    sel,
};
use objc2_foundation::NSString;
use objc2_ui_kit::{UIApplication, UIApplicationState, UIPasteboard, UIView};

/// Registers the iOS surface hook before the development host starts.
///
/// An error means another tool already installed a surface hook.
pub fn install() -> Result<(), String> {
    nsh_testing::agent::set_surface_hook(opened)
        .map_err(|_| "a development surface hook is already installed".into())
}

fn opened(opened: &OpenedSurface<'_>) -> Option<SurfaceAttachment> {
    let surface = opened.surface.downcast_ref::<DevelopmentSurface>()?;
    match Attachment::start(surface) {
        Ok(attachment) => attachment,
        Err(error) => {
            log::error!("cannot start GPUI agent: {error}");
            surface.on_connected(move |client, show_error| {
                client.log(
                    log::Level::Error.into(),
                    "nsh_gpui_agent",
                    &format!("cannot start GPUI agent; continuing development without it: {error}"),
                );
                show_error("GPUI agent unavailable", &error);
            });
            None
        }
    }
}

struct Attachment {
    alive: Arc<AtomicBool>,
    _worker: crate::WorkerHandle,
}

impl Attachment {
    fn start(surface: &DevelopmentSurface) -> Result<Option<SurfaceAttachment>, String> {
        if !matches!(std::env::var("GPUI_AGENT").as_deref(), Ok("1" | "true")) {
            return Ok(None);
        }
        if !cfg!(target_abi = "sim") {
            return Err("GPUI agent attach requires the iOS Simulator".into());
        }
        if !cfg!(debug_assertions) {
            return Err("GPUI agent attach is unavailable in release builds".into());
        }
        let home = std::env::var_os("HOME").ok_or("app data container is unavailable")?;
        let token_path = std::path::PathBuf::from(home).join("Library/Caches/gpui-agent-token");
        let token = std::fs::read_to_string(&token_path);
        let removed = std::fs::remove_file(&token_path);
        let token = token.map_err(|_| "cannot read the GPUI-agent token file")?;
        removed.map_err(|_| "cannot remove the GPUI-agent token file")?;
        let address = std::env::var("GPUI_AGENT_ADDR").unwrap_or_else(|_| "127.0.0.1:17421".into());
        let address = address
            .parse()
            .map_err(|_| "GPUI-agent address is invalid")?;
        crate::validate_worker_config(address, &token)?;
        let model = Arc::new(Model::default());
        let alive = Arc::new(AtomicBool::new(true));
        let native = IosNative {
            native: surface.native(),
            surface: surface.clone(),
            alive: alive.clone(),
            guide_laid_out: AtomicBool::new(false),
        };
        let agent = Arc::new(Agent::requiring_native_hit_test(
            model.clone(),
            Box::new(native),
        ));
        let screenshots = std::path::PathBuf::from(
            std::env::var_os("HOME").ok_or("app data container is unavailable")?,
        )
        .join("Library/Caches/gpui-agent");
        std::fs::create_dir_all(&screenshots)
            .map_err(|_| "cannot create GPUI-agent screenshot directory")?;
        let host = crate::NshAgentHost::new("Native Shell", crate::PlatformKind::Mobile, agent)?
            .with_screenshot_directory(screenshots);
        let worker = crate::spawn_worker(address, token, host)?;
        Ok(Some(SurfaceAttachment::new(
            Some(model),
            Box::new(Self {
                alive,
                _worker: worker,
            }),
        )))
    }
}

impl Drop for Attachment {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
    }
}

struct IosNative {
    native: Box<dyn Native>,
    surface: DevelopmentSurface,
    alive: Arc<AtomicBool>,
    /// The window's keyboard layout guide has been laid out once.
    guide_laid_out: AtomicBool,
}

/// The input editor in an input container (`None` outside one): NSH's
/// `Field` or `Area`, both of which adopt UIKit's `UITextInput` contract.
fn input_editor(view: &UIView) -> Option<Retained<UIView>> {
    if view.respondsToSelector(sel!(selectedTextRange)) {
        return Some(view.retain());
    }
    view.subviews()
        .iter()
        .find_map(|subview| input_editor(&subview))
}

/// The selection of an input editor, in UTF-16 units.
fn input_selection(view: &UIView) -> Option<(u32, u32)> {
    // SAFETY: `input_editor` returns only a view that answers
    // `selectedTextRange`; NSH's input editors adopt `UITextInput`, whose
    // positions and offsets use UTF-16 units.
    unsafe {
        let range: Option<Retained<AnyObject>> = msg_send![view, selectedTextRange];
        let range = range?;
        let beginning: Retained<AnyObject> = msg_send![view, beginningOfDocument];
        let start: Retained<AnyObject> = msg_send![&range, start];
        let end: Retained<AnyObject> = msg_send![&range, end];
        let start: isize = msg_send![view, offsetFromPosition: &*beginning, toPosition: &*start];
        let end: isize = msg_send![view, offsetFromPosition: &*beginning, toPosition: &*end];
        let start = u32::try_from(start).ok()?;
        let end = u32::try_from(end).ok()?;
        (start <= end).then_some((start, end))
    }
}

impl StrictNative for IosNative {
    fn available(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    fn focus_known(&self) -> bool {
        true
    }

    fn app_focused(&self) -> bool {
        self.surface
            .with_views(|_, window, _| {
                UIApplication::sharedApplication(objc2::MainThreadMarker::from(window))
                    .applicationState()
                    == UIApplicationState::Active
                    && window.isKeyWindow()
            })
            .unwrap_or(false)
    }

    fn hit_at(&self, at: Point<Points>) -> Result<Option<NodeId>, String> {
        self.surface
            .with_views(move |_, window, mounted| {
                let point =
                    objc2_core_foundation::CGPoint::new(f64::from(at.x.0), f64::from(at.y.0));
                let Some(hit) = window.hitTest_withEvent(point, None) else {
                    return Ok(None);
                };
                if !mounted.is_available() {
                    return Err("native surface is unavailable".to_owned());
                }
                let mut current = Some(hit);
                while let Some(native) = current {
                    let tag = native.tag();
                    if tag >= 0
                        && let Some(owner) = mounted.get(tag as NodeId)
                        && std::ptr::eq::<UIView>(&*owner, &*native)
                    {
                        return Ok(Some(tag as NodeId));
                    }
                    current = native.superview();
                }
                Ok(None)
            })
            .unwrap_or_else(|| Err("the window is gone".to_owned()))
    }

    /// The docked software keyboard's frame, from the window's keyboard
    /// layout guide (iOS 15): the guide sits on the bottom safe area while no
    /// keyboard shows, so a guide no taller than that area is no keyboard.
    /// A floating or undocked iPad keyboard is not followed by the guide. The
    /// guide takes the end frame as the keyboard starts to slide; the agent
    /// counts a frame once it has stayed put (`Agent::keyboard_frame`).
    fn keyboard_frame(&self) -> Result<Option<Bounds<Points>>, String> {
        let _ = &self.guide_laid_out;
        self.surface
            .with_views(move |_, window, _| {
                let guide = window.keyboardLayoutGuide();
                // UIKit makes the guide on first use; its frame is zero until
                // a layout pass places it.
                window.layoutIfNeeded();
                let frame = guide.layoutFrame();
                let bottom_safe_area = window.safeAreaInsets().bottom;
                (frame.size.height - bottom_safe_area > 1.0).then(|| {
                    Bounds::new(
                        Point::new(Points(frame.origin.x as f32), Points(frame.origin.y as f32)),
                        Size::new(
                            Points(frame.size.width as f32),
                            Points(frame.size.height as f32),
                        ),
                    )
                })
            })
            .ok_or_else(|| "the window is gone".to_owned())
    }

    fn fire_keybinding(&self, binding: &SemanticKeybinding) -> Result<(), String> {
        let Some(id) = binding.keymap_id() else {
            return Err(NATIVE_KEYBINDING_UNSUPPORTED.into());
        };
        let _ = id;
        // The iOS development surface does not yet expose the mounted
        // key-command dispatcher. Needed kit signature:
        // `pub fn key_command(&self, id: &str) -> bool` on
        // `nsh_platform_ios::dev::MountedViews<'_>`; without it the plug
        // cannot fire one exact keymap binding rather than its chord.
        Err(NATIVE_KEYBINDING_UNSUPPORTED.into())
    }

    fn input_selections(&self, ids: &[NodeId]) -> std::collections::HashMap<NodeId, (u32, u32)> {
        self.surface
            .with_views(move |_, _, mounted| {
                ids.iter()
                    .filter_map(|id| {
                        let container = mounted.get(*id)?;
                        let editor = input_editor(&container)?;
                        Some((*id, input_selection(&editor)?))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Shows the editor of the focused input, or resigns it to hide the
    /// software keyboard. UIKit can show a keyboard only for a first
    /// responder; unlike Android, hiding resigns that responder, so a show
    /// needs the input still tracked as focused by the surface.
    fn keyboard(&self, shown: bool) -> Result<(), String> {
        let focused = self.native.focused();
        let done = self
            .surface
            .with_views(move |_, window, mounted| {
                let editor = focused.and_then(|id| {
                    mounted
                        .get(id)
                        .and_then(|container| input_editor(&container))
                });
                if shown {
                    let Some(editor) = editor else {
                        return Err("no input has the focus".to_owned());
                    };
                    return Ok(editor.becomeFirstResponder());
                }
                if let Some(editor) = editor {
                    Ok(editor.resignFirstResponder())
                } else {
                    Ok(window.endEditing(true))
                }
            })
            .ok_or_else(|| "the window is gone".to_owned())??;
        done.then_some(())
            .ok_or_else(|| "iOS could not change the software keyboard".to_owned())
    }

    fn clipboard_generation(&self) -> Option<u64> {
        self.surface
            .with_views(|_, _, _| {
                // SAFETY: read on the main queue through `with_views`; a
                // nonnegative pasteboard change count is the platform's
                // clipboard generation.
                u64::try_from(unsafe { UIPasteboard::generalPasteboard().changeCount() }).ok()
            })
            .flatten()
    }

    fn clipboard_text_is(&self, text: &str) -> Option<bool> {
        self.surface.with_views(move |_, _, _| {
            // SAFETY: read on the main queue through `with_views`. The
            // string itself stays inside the platform comparison.
            let expected = NSString::from_str(text);
            unsafe { UIPasteboard::generalPasteboard().string() }
                .is_some_and(|clip| *clip == *expected)
        })
    }
}

impl Native for IosNative {
    fn bounds(&self, id: NodeId) -> Option<Bounds<Points>> {
        self.native.bounds(id)
    }
    fn text_bounds(&self, text: NodeId, start: u32, end: u32) -> Option<Bounds<Points>> {
        self.native.text_bounds(text, start, end)
    }
    fn scroll_room(&self, id: NodeId, horizontal: bool) -> Option<(Points, Points)> {
        self.native.scroll_room(id, horizontal)
    }
    fn scroll_insets(&self, id: NodeId, horizontal: bool) -> (Points, Points) {
        self.native.scroll_insets(id, horizontal)
    }

    fn covered(&self, id: NodeId, at: Point<Points>) -> Option<String> {
        self.native.covered(id, at)
    }

    fn opening(&self) -> bool {
        self.native.opening()
    }

    fn take_unanswered(&self) -> Option<String> {
        self.native.take_unanswered()
    }

    fn try_type_text(&self, text: &str) -> Result<(), String> {
        self.native.try_type_text(text)
    }

    fn try_key(&self, key: Key) -> Result<(), String> {
        self.native.try_key(key)
    }

    fn viewport(&self) -> Size<Points> {
        self.native.viewport()
    }
    fn press(&self, at: Point<Points>) {
        self.native.press(at);
    }
    fn long_press(&self, at: Point<Points>, hold: Duration) {
        self.native.long_press(at, hold);
    }
    fn scroll(&self, at: Point<Points>, delta: Point<Points>) {
        self.native.scroll(at, delta);
    }
    fn drag(
        &self,
        from: Point<Points>,
        to: Point<Points>,
        options: nsh_testing::DragOptions,
    ) -> Result<(), String> {
        self.native.drag(from, to, options)
    }
    fn paste(&self, content: &nsh_core::PasteEvent) -> Result<(), String> {
        self.native.paste(content)
    }
    fn focused(&self) -> Option<NodeId> {
        self.native.focused()
    }
    fn type_text(&self, text: &str) {
        self.native.type_text(text);
    }
    fn key(&self, key: Key) {
        self.native.key(key);
    }
    fn press_keys(&self, keys: &str) -> Result<(), String> {
        self.native.press_keys(keys)
    }
    fn input_text(&self, id: NodeId) -> Option<String> {
        self.native.input_text(id)
    }
    fn back(&self) -> Result<(), String> {
        self.native.back()
    }
    fn system_control(&self, name: SystemName<'_>) -> Option<Bounds<Points>> {
        self.native.system_control(name)
    }
    fn system_menu_open(&self) -> bool {
        self.native.system_menu_open()
    }
    fn choose_menu_item(&self, path: &[String]) -> Result<(), String> {
        self.native.choose_menu_item(path)
    }
    fn close_menu(&self) -> Result<(), String> {
        self.native.close_menu()
    }
    fn answer_dialog(&self, button: Option<&str>) -> Result<(), String> {
        self.native.answer_dialog(button)
    }
    fn animating(&self) -> bool {
        self.native.animating()
    }
    fn screenshot(&self) -> Result<Vec<u8>, String> {
        self.native.screenshot()
    }
    fn resize(&self, width: Points, height: Points) -> Result<(), String> {
        self.native.resize(width, height)
    }
    fn set_dark(&self, dark: bool) -> Result<(), String> {
        self.native.set_dark(dark)
    }
    fn quit(&self) {
        self.native.quit();
    }
}
