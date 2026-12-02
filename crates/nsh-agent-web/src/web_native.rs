//! Native geometry and trusted input for an owned Web page, over the
//! development server and Chrome DevTools protocol ([`cdp`]).
//!
//! [`cdp`]: crate::cdp

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use nsh_core::{
    NodeId,
    geometry::{Bounds, Point, Points, Size, point},
    keymap::shifted,
};
use nsh_dev::{
    DevServer,
    protocol::{SceneQuery, TestStep},
};
use nsh_testing::agent::{Key, Native};
use serde_json::{Value, json};

use crate::cdp::Page;

/// How long the page may take to answer a question about the app.
pub(crate) const ASK: Duration = Duration::from_secs(10);
/// A press's hold, as a quick click's.
const CLICK: Duration = Duration::from_millis(60);
/// A precise scroll's events, a display frame apart.
const FRAME: Duration = Duration::from_millis(16);
/// How far one wheel event moves at most, in CSS pixels.
const SCROLL_STEP: f32 = 20.0;

/// The viewport of `page`, `width` × `height` CSS pixels.
pub(crate) fn set_size(page: &Page, width: Points, height: Points) -> Result<(), String> {
    page.call(
        "Emulation.setDeviceMetricsOverride",
        json!({
            "width": width.0.round() as i64,
            "height": height.0.round() as i64,
            // The display's own.
            "deviceScaleFactor": 0,
            "mobile": false,
        }),
    )
    .map(drop)
}

/// The page's part of the agent: where views are (the page answers) and the
/// browser's input there. CSS pixels are points.
pub(crate) struct WebNative {
    page: Arc<Page>,
    server: Arc<DevServer>,
    scene: WebScene,
    /// A GPUI agent's (`nsh run`, [`crate::web_agent`]): it answers what
    /// strict mode asks (hits, focus, text bounds, the keys it can send);
    /// a test's agent keeps the trait's defaults, as before.
    agent: bool,
    failure: Mutex<Option<String>>,
    /// CDP modifier bits currently held for pointer input.
    held_modifiers: Mutex<u32>,
}

pub(crate) struct WebScene {
    server: Arc<DevServer>,
    tab_mode: bool,
}

impl WebScene {
    pub(crate) fn new(server: Arc<DevServer>, tab_mode: bool) -> Self {
        Self { server, tab_mode }
    }

    fn query<T: serde::de::DeserializeOwned>(&self, query: SceneQuery) -> Result<T, String> {
        let value = self
            .server
            .step(TestStep::Scene { query }, ASK)
            .map_err(|error| {
                if self.tab_mode && !self.server.has_tester() {
                    "no tab has opened the agent's page yet".to_owned()
                } else {
                    error
                }
            })?;
        serde_json::from_value(value).map_err(|e| format!("the page answered oddly: {e}"))
    }

    pub(crate) fn hit_at(&self, at: Point<Points>) -> Result<Option<NodeId>, String> {
        self.page("hit_at", json!({"x":at.x.0, "y":at.y.0}))
    }

    pub(crate) fn bounds(&self, id: NodeId) -> Option<Bounds<Points>> {
        self.query::<Option<[f32; 4]>>(SceneQuery::Bounds { id })
            .ok()
            .flatten()
            .map(|[x, y, width, height]| {
                Bounds::new(
                    point(Points(x), Points(y)),
                    Size::new(Points(width), Points(height)),
                )
            })
    }

    pub(crate) fn text_bounds(&self, id: NodeId, start: u32, end: u32) -> Option<Bounds<Points>> {
        self.query::<Option<[f32; 4]>>(SceneQuery::TextBounds { id, start, end })
            .ok()
            .flatten()
            .map(|[x, y, width, height]| {
                Bounds::new(
                    point(Points(x), Points(y)),
                    Size::new(Points(width), Points(height)),
                )
            })
    }

    pub(crate) fn focused(&self) -> Option<NodeId> {
        self.page::<Option<u32>>("focused", json!({}))
            .ok()
            .flatten()
            .and_then(|id| NodeId::try_from(id).ok())
    }

    pub(crate) fn input_text(&self, id: NodeId) -> Option<String> {
        self.page("input_text", json!({"id":id})).ok().flatten()
    }

    pub(crate) fn input_selections(
        &self,
        ids: &[NodeId],
    ) -> std::collections::HashMap<NodeId, (u32, u32)> {
        let answered: std::collections::HashMap<u32, (u32, u32)> = self
            .page("input_selections", json!({ "ids": ids }))
            .unwrap_or_default();
        strict_input_selections(ids, answered)
    }

    pub(crate) fn viewport(&self) -> Size<Points> {
        let [width, height] = self
            .query::<[f32; 2]>(SceneQuery::Viewport)
            .unwrap_or([0.0, 0.0]);
        Size::new(Points(width), Points(height))
    }

    pub(crate) fn animating(&self) -> bool {
        self.query::<bool>(SceneQuery::Animating).unwrap_or(false)
    }

    pub(crate) fn app_focused(&self) -> bool {
        self.page::<bool>("app_focused", json!({})).unwrap_or(false)
    }

    pub(crate) fn focus_node(&self, id: NodeId) -> Result<(), String> {
        if self.page::<bool>("focus", json!({"id":id}))? {
            Ok(())
        } else {
            Err(format!("node {id} cannot receive native focus"))
        }
    }

    fn page<T: serde::de::DeserializeOwned>(&self, name: &str, args: Value) -> Result<T, String> {
        let value = self.server.step(
            TestStep::Page {
                name: name.into(),
                args,
            },
            ASK,
        )?;
        serde_json::from_value(value).map_err(|e| format!("the page answered oddly: {e}"))
    }
}

/// Keeps only requested, strictly ordered selections from a page answer.
fn strict_input_selections(
    requested: &[NodeId],
    answered: std::collections::HashMap<NodeId, (u32, u32)>,
) -> std::collections::HashMap<NodeId, (u32, u32)> {
    let requested: std::collections::HashSet<_> = requested.iter().copied().collect();
    answered
        .into_iter()
        .filter(|(id, (start, end))| requested.contains(id) && start <= end)
        .collect()
}

/// Modifier bits of the protocol's input events.
const ALT: u32 = 1;
const CTRL: u32 = 2;
const META: u32 = 4;
const SHIFT: u32 = 8;

/// One named modifier key as its CDP key event fields and modifier bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ModifierKey {
    key: &'static str,
    code: &'static str,
    vk: u32,
    bit: u32,
}

impl ModifierKey {
    const CTRL: Self = Self {
        key: "Control",
        code: "ControlLeft",
        vk: 17,
        bit: CTRL,
    };
    const SHIFT: Self = Self {
        key: "Shift",
        code: "ShiftLeft",
        vk: 16,
        bit: SHIFT,
    };
    const ALT: Self = Self {
        key: "Alt",
        code: "AltLeft",
        vk: 18,
        bit: ALT,
    };
    const CMD: Self = Self {
        key: "Meta",
        code: "MetaLeft",
        vk: 91,
        bit: META,
    };

    fn from_name(name: &str) -> Result<Self, String> {
        match name {
            "ctrl" => Ok(Self::CTRL),
            "shift" => Ok(Self::SHIFT),
            "alt" => Ok(Self::ALT),
            "cmd" => Ok(Self::CMD),
            _ => Err(format!("{name:?} is not a holdable modifier key")),
        }
    }

    fn event(self, kind: &str, modifiers: u32) -> Value {
        json!({
            "type": kind,
            "key": self.key,
            "code": self.code,
            "windowsVirtualKeyCode": self.vk,
            "modifiers": modifiers,
        })
    }
}

/// A key's DOM `key` and `code` names, as the browser's events carry them.
pub(crate) fn dom_key(key: nsh_core::keymap::Key, shift: bool) -> Option<(String, String)> {
    use nsh_core::keymap::Key;
    let named = |key: &str, code: &str| Some((key.to_owned(), code.to_owned()));
    match key {
        Key::Enter => named("Enter", "Enter"),
        Key::Escape => named("Escape", "Escape"),
        Key::Tab => named("Tab", "Tab"),
        Key::Backspace => named("Backspace", "Backspace"),
        Key::Delete => named("Delete", "Delete"),
        Key::Insert => named("Insert", "Insert"),
        Key::Up => named("ArrowUp", "ArrowUp"),
        Key::Down => named("ArrowDown", "ArrowDown"),
        Key::Left => named("ArrowLeft", "ArrowLeft"),
        Key::Right => named("ArrowRight", "ArrowRight"),
        Key::Home => named("Home", "Home"),
        Key::End => named("End", "End"),
        Key::PageUp => named("PageUp", "PageUp"),
        Key::PageDown => named("PageDown", "PageDown"),
        Key::F(n) => Some((format!("F{n}"), format!("F{n}"))),
        Key::Char(' ') => named(" ", "Space"),
        Key::Char(c) => {
            let code = match c {
                'a'..='z' => format!("Key{}", c.to_ascii_uppercase()),
                '0'..='9' => format!("Digit{c}"),
                ';' => "Semicolon".into(),
                '=' => "Equal".into(),
                ',' => "Comma".into(),
                '-' => "Minus".into(),
                '.' => "Period".into(),
                '/' => "Slash".into(),
                '`' => "Backquote".into(),
                '[' => "BracketLeft".into(),
                '\\' => "Backslash".into(),
                ']' => "BracketRight".into(),
                '\'' => "Quote".into(),
                _ => return None,
            };
            let typed = if shift { shifted(c) } else { c };
            Some((typed.to_string(), code))
        }
    }
}

impl WebNative {
    /// The agent's part of `page`, whose questions `server` asks.
    pub(crate) fn new(page: Arc<Page>, server: Arc<DevServer>, agent: bool) -> WebNative {
        WebNative {
            page,
            scene: WebScene::new(server.clone(), false),
            server,
            agent,
            failure: Mutex::new(None),
            held_modifiers: Mutex::new(0),
        }
    }

    /// What the page answers of `query`.
    fn query<T: serde::de::DeserializeOwned>(&self, query: SceneQuery) -> Result<T, String> {
        self.scene.query(query)
    }

    fn call(&self, method: &str, params: Value) {
        if let Err(err) = self.page.call(method, params) {
            log::warn!("{err}");
            if self.agent {
                let mut failure = self.failure.lock().unwrap_or_else(|e| e.into_inner());
                if failure.is_none() {
                    *failure = Some(err);
                }
            }
        }
    }

    fn edit(&self, edit: impl FnOnce()) {
        let allowed = self.scene.page::<Value>("editable", json!({})).map(drop);
        edit_if_allowed(&self.failure, allowed, edit);
    }

    fn mouse(&self, kind: &str, at: Point<Points>, buttons: u32) {
        self.call(
            "Input.dispatchMouseEvent",
            json!({
                "type": kind,
                "x": at.x.0,
                "y": at.y.0,
                // A move with the button down is a drag of it, as
                // Playwright sends it.
                "button": if kind == "mouseMoved" && buttons == 0 { "none" } else { "left" },
                "buttons": buttons,
                "clickCount": 1,
                "modifiers": self.held_modifiers(),

            }),
        );
    }

    fn click(&self, at: Point<Points>, hold: Duration) {
        self.mouse("mouseMoved", at, 0);
        self.mouse("mousePressed", at, 1);
        std::thread::sleep(hold);
        self.mouse("mouseReleased", at, 0);
    }

    fn held_modifiers(&self) -> u32 {
        *self
            .held_modifiers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// A key's press and release. `commands` are the editing commands the
    /// key runs on macOS, where the browser leaves them to the system's
    /// key bindings (none reach it headless), as Playwright sends them.
    fn press_key(
        &self,
        key: &str,
        code: &str,
        vk: u32,
        modifiers: u32,
        commands: &[&str],
        text: Option<(&str, &str)>,
    ) {
        let commands: &[&str] = if cfg!(target_os = "macos") {
            commands
        } else {
            &[]
        };
        let event = |kind: &str| {
            json!({
                "type": kind,
                "key": key,
                "code": code,
                "windowsVirtualKeyCode": vk,
                "modifiers": modifiers,
            })
        };
        let mut down = event("rawKeyDown");
        if key == "Enter" {
            down["type"] = "keyDown".into();
            down["text"] = "\r".into();
            down["unmodifiedText"] = "\r".into();
        }
        if let Some((typed, unmodified)) = text {
            down["type"] = "keyDown".into();
            down["text"] = typed.into();
            down["unmodifiedText"] = unmodified.into();
        }
        if !commands.is_empty() {
            down["commands"] = json!(commands);
        }
        self.call("Input.dispatchKeyEvent", down);
        self.call("Input.dispatchKeyEvent", event("keyUp"));
    }
}

/// `keys` (a keystroke as `nsh/keymap` names it, `mod` the browser's
/// platform's command key) and the DOM key it is sent as. An error for
/// what a browser's keyboard has no key for.
pub(crate) fn browser_keys(
    keys: &str,
) -> Result<(nsh_core::keymap::Keystroke, (String, String)), String> {
    let stroke = nsh_core::keymap::Keystroke::parse_with(keys, cfg!(target_os = "macos"))
        .map_err(|e| e.to_string())?;
    let dom = dom_key(stroke.key, stroke.modifiers.shift)
        .ok_or_else(|| format!("{keys:?} has no key on a browser's keyboard"))?;
    Ok((stroke, dom))
}

impl Native for WebNative {
    fn text_bounds(&self, text: NodeId, start: u32, end: u32) -> Option<Bounds<Points>> {
        self.scene.text_bounds(text, start, end)
    }

    fn bounds(&self, id: NodeId) -> Option<Bounds<Points>> {
        self.scene.bounds(id)
    }

    fn viewport(&self) -> Size<Points> {
        self.scene.viewport()
    }

    fn press(&self, at: Point<Points>) {
        self.click(at, CLICK);
    }

    fn long_press(&self, at: Point<Points>, hold: Duration) {
        self.click(at, hold);
    }

    fn scroll(&self, at: Point<Points>, delta: Point<Points>) {
        self.mouse("mouseMoved", at, 0);
        let (dx, dy) = (delta.x.0, delta.y.0);
        // A precise touchpad's events, a frame apart, adding up to it.
        let n = (dx.abs().max(dy.abs()) / SCROLL_STEP).ceil().max(1.0) as u32;
        for _ in 0..n {
            self.call(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mouseWheel",
                    "x": at.x.0,
                    "y": at.y.0,
                    "deltaX": dx / n as f32,
                    "deltaY": dy / n as f32,
                }),
            );
            std::thread::sleep(FRAME);
        }
    }

    fn drag(
        &self,
        from: Point<Points>,
        to: Point<Points>,
        options: nsh_testing::DragOptions,
    ) -> Result<(), String> {
        nsh_testing::agent::refuse_custom_drag("drag", options)?;
        self.mouse("mouseMoved", from, 0);
        self.mouse("mousePressed", from, 1);
        std::thread::sleep(nsh_testing::agent::LANDING);
        let mut last = from;
        for at in nsh_testing::agent::drag_path(from, to) {
            std::thread::sleep(FRAME);
            self.mouse("mouseMoved", at, 1);
            last = at;
        }
        self.mouse("mouseReleased", last, 0);
        Ok(())
    }

    fn mouse(&self) -> bool {
        true
    }

    fn focused(&self) -> Option<NodeId> {
        self.scene.focused()
    }

    fn paste(&self, content: &nsh_core::PasteEvent) -> Result<(), String> {
        use base64::Engine as _;
        let files: Vec<Value> = content
            .files
            .iter()
            .map(|f| {
                json!({
                    "name": f.name,
                    "type": f.mime,
                    "data": base64::engine::general_purpose::STANDARD.encode(&f.data),
                })
            })
            .collect();
        let content_json = json!({
            "text": content.text,
            "html": content.html,
            "uris": content.uris,
            "files": files,
        });
        // The content on the paste's own clipboard data, as the browser
        // gives a user's paste (the system's clipboard stays as it was).
        let expression = format!(
            "(() => {{ const c = {content_json}; const data = new DataTransfer(); \
             if (c.text) data.setData('text/plain', c.text); \
             if (c.html) data.setData('text/html', c.html); \
             if (c.uris.length) data.setData('text/uri-list', c.uris.join('\\r\\n')); \
             for (const f of c.files) data.items.add(new File(\
               [Uint8Array.from(atob(f.data), (ch) => ch.charCodeAt(0))], f.name, {{ type: f.type }})); \
             const target = document.activeElement ?? document.body; \
             return target.dispatchEvent(new ClipboardEvent('paste', \
               {{ clipboardData: data, bubbles: true, cancelable: true }})); }})()"
        );
        let result = self.page.call(
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true }),
        )?;
        if let Some(error) = result.get("exceptionDetails") {
            return Err(format!("the page refused the paste: {error}"));
        }
        // A page's event has no default action: what the browser's paste
        // would insert where nothing prevented it, with its trusted input.
        if result["result"]["value"].as_bool() == Some(true) && !content.text.is_empty() {
            self.call("Input.insertText", json!({ "text": content.text }));
        }
        Ok(())
    }

    fn right_click(&self, at: Point<Points>) -> Result<(), String> {
        dispatch_right_click(at, self.held_modifiers(), |params| {
            self.page.call("Input.dispatchMouseEvent", params).map(drop)
        })
    }

    fn hover(&self, at: Point<Points>) -> Result<(), String> {
        // From next to it, as a mouse arrives: the browser reports no move
        // to where the mouse already is (scrolling into view can leave it
        // there, the page moving under it).
        let near = Point::new(at.x - Points(1.0), at.y - Points(1.0));
        self.mouse("mouseMoved", near, 0);
        self.mouse("mouseMoved", at, 0);
        Ok(())
    }

    fn press_keys(&self, keys: &str) -> Result<(), String> {
        let (stroke, (key, code)) = browser_keys(keys)?;
        let m = stroke.modifiers;
        let vk = u32::from(stroke.key.virtual_key().unwrap_or(0));
        let mut modifiers = 0;
        for (on, bit) in [
            (m.alt, ALT),
            (m.ctrl, CTRL),
            (m.cmd, META),
            (m.shift, SHIFT),
        ] {
            if on {
                modifiers |= bit;
            }
        }
        // A character's key types it, with its key's code and modifiers,
        // so a shortcut can take it before a focused input does.
        let unmodified = match stroke.key {
            nsh_core::keymap::Key::Char(c) if !(m.ctrl || m.alt || m.cmd) => Some(c.to_string()),
            _ => None,
        };
        self.press_key(
            &key,
            &code,
            vk,
            modifiers,
            &[],
            unmodified.as_deref().map(|c| (key.as_str(), c)),
        );
        Ok(())
    }

    fn hold_keys(&self, keys: &str, down: bool) -> Result<(), String> {
        hold_modifier_keys(&self.held_modifiers, keys, down, |params| {
            self.page.call("Input.dispatchKeyEvent", params).map(drop)
        })
    }

    fn type_text(&self, text: &str) {
        self.edit(|| {
            for ch in text.chars() {
                let ch = ch.to_string();
                self.call(
                    "Input.dispatchKeyEvent",
                    json!({ "type": "keyDown", "key": ch, "text": ch, "unmodifiedText": ch }),
                );
                self.call(
                    "Input.dispatchKeyEvent",
                    json!({ "type": "keyUp", "key": ch }),
                );
            }
        });
    }

    fn key(&self, key: Key) {
        match key {
            Key::Return => self.press_key("Enter", "Enter", 13, 0, &[], None),
            Key::Backspace => self
                .edit(|| self.press_key("Backspace", "Backspace", 8, 0, &["deleteBackward"], None)),
            Key::SelectAll => {
                // The platform's command key: Command on macOS, else Ctrl.
                let modifier = if cfg!(target_os = "macos") {
                    ModifierKey::CMD
                } else {
                    ModifierKey::CTRL
                };
                self.call(
                    "Input.dispatchKeyEvent",
                    modifier.event("rawKeyDown", modifier.bit),
                );
                self.press_key("a", "KeyA", 65, modifier.bit, &["selectAll"], None);
                self.call("Input.dispatchKeyEvent", modifier.event("keyUp", 0));
            }
        }
    }

    fn input_text(&self, id: NodeId) -> Option<String> {
        self.scene.input_text(id)
    }

    fn back(&self) -> Result<(), String> {
        // The browser's back button: the page's history, which the app's
        // navigation keeps.
        self.page
            .call(
                "Runtime.evaluate",
                json!({ "expression": "history.back()" }),
            )
            .map(drop)
    }

    fn forward(&self) -> Result<(), String> {
        // The browser's forward button.
        self.page
            .call(
                "Runtime.evaluate",
                json!({ "expression": "history.forward()" }),
            )
            .map(drop)
    }

    fn answer_dialog(&self, button: Option<&str>) -> Result<(), String> {
        let [x, y] = self.query::<[f32; 2]>(SceneQuery::DialogPoint {
            button: button.map(str::to_owned),
        })?;
        self.click(point(Points(x), Points(y)), CLICK);
        Ok(())
    }

    fn animating(&self) -> bool {
        self.scene.animating()
    }

    fn screenshot(&self) -> Result<Vec<u8>, String> {
        use base64::Engine as _;
        let shot = self
            .page
            .call("Page.captureScreenshot", json!({ "format": "png" }))?;
        let data = shot["data"]
            .as_str()
            .ok_or("the browser took no screenshot")?;
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| format!("the browser's screenshot: {e}"))
    }

    fn resize(&self, width: Points, height: Points) -> Result<(), String> {
        set_size(&self.page, width, height)
    }

    fn set_dark(&self, dark: bool) -> Result<(), String> {
        self.page
            .call(
                "Emulation.setEmulatedMedia",
                json!({
                    "features": [{
                        "name": "prefers-color-scheme",
                        "value": if dark { "dark" } else { "light" },
                    }],
                }),
            )
            .map(drop)
    }

    fn quit(&self) {
        self.page.close();
    }
}

impl nsh_agent_actions::StrictNative for WebNative {
    fn take_failure(&self) -> Option<String> {
        self.failure
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    fn available(&self) -> bool {
        !self.agent
            || (!self.page.closed() && self.page.browser().alive() && self.server.has_tester())
    }

    fn hit_at(&self, at: Point<Points>) -> Result<Option<NodeId>, String> {
        if !self.agent {
            return Err(nsh_agent_actions::NATIVE_HIT_TEST_UNSUPPORTED.into());
        }
        self.scene.hit_at(at)
    }

    fn validate_keys(&self, keys: &str) -> Result<(), String> {
        if !self.agent {
            return Ok(());
        }
        browser_keys(keys).map(drop)
    }

    fn focus_node(&self, id: NodeId) -> Result<(), String> {
        if !self.agent {
            return Err(nsh_agent_actions::NATIVE_FOCUS_UNSUPPORTED.into());
        }
        self.scene.focus_node(id)
    }

    /// A GPUI agent's page reports its focus ([`Native::focused`]): `None` there means nothing has it, so a press that
    /// leaves nothing focused is refused. A test's agent keeps the default, as its other strict answers do.
    fn focus_known(&self) -> bool {
        self.agent
    }

    fn supports_secondary_press(&self) -> bool {
        self.agent
    }

    fn supports_pointer_modifiers(&self) -> bool {
        self.agent
    }

    fn supports_key_modifiers(&self) -> bool {
        self.agent
    }

    fn app_focused(&self) -> bool {
        self.agent && self.scene.app_focused()
    }

    fn input_selections(&self, ids: &[NodeId]) -> std::collections::HashMap<NodeId, (u32, u32)> {
        self.scene.input_selections(ids)
    }
}

fn dispatch_right_click(
    at: Point<Points>,
    modifiers: u32,
    mut dispatch: impl FnMut(Value) -> Result<(), String>,
) -> Result<(), String> {
    dispatch(json!({
        "type": "mouseMoved",
        "x": at.x.0,
        "y": at.y.0,
        "button": "none",
        "buttons": 0,
        "clickCount": 1,
        "modifiers": modifiers,
    }))?;
    for (kind, buttons) in [("mousePressed", 2), ("mouseReleased", 0)] {
        dispatch(json!({
            "type": kind,
            "x": at.x.0,
            "y": at.y.0,
            "button": "right",
            "buttons": buttons,
            "clickCount": 1,
            "modifiers": modifiers,
        }))?;
    }
    Ok(())
}

fn hold_modifier_keys(
    held_modifiers: &Mutex<u32>,
    keys: &str,
    down: bool,
    mut dispatch: impl FnMut(Value) -> Result<(), String>,
) -> Result<(), String> {
    // Validate the complete chord before any transition, so one unknown
    // key never leaves an earlier key held.
    let names: Vec<&str> = keys.split('+').filter(|name| !name.is_empty()).collect();
    if names.is_empty() {
        return Err("hold_keys needs modifier key names".into());
    }
    let parsed = names
        .iter()
        .map(|name| ModifierKey::from_name(name))
        .collect::<Result<Vec<_>, _>>()?;

    if down {
        let mut pressed: Vec<ModifierKey> = Vec::with_capacity(parsed.len());
        for key in parsed {
            let current = *held_modifiers.lock().unwrap_or_else(|e| e.into_inner());
            let next = current | key.bit;
            if let Err(error) = dispatch(key.event("rawKeyDown", next)) {
                let mut rollback_errors = Vec::new();
                for held in pressed.into_iter().rev() {
                    let current = *held_modifiers.lock().unwrap_or_else(|e| e.into_inner());
                    let next = current & !held.bit;
                    match dispatch(held.event("keyUp", next)) {
                        Ok(()) => {
                            *held_modifiers.lock().unwrap_or_else(|e| e.into_inner()) &= !held.bit;
                        }
                        Err(rollback_error) => rollback_errors.push(rollback_error),
                    }
                }
                return if rollback_errors.is_empty() {
                    Err(error)
                } else {
                    Err(format!(
                        "{error}; releasing earlier held modifiers also failed: {}",
                        rollback_errors.join("; ")
                    ))
                };
            }
            *held_modifiers.lock().unwrap_or_else(|e| e.into_inner()) |= key.bit;
            pressed.push(key);
        }
        Ok(())
    } else {
        let mut errors = Vec::new();
        for key in parsed.into_iter().rev() {
            let current = *held_modifiers.lock().unwrap_or_else(|e| e.into_inner());
            let next = current & !key.bit;
            match dispatch(key.event("keyUp", next)) {
                Ok(()) => {
                    *held_modifiers.lock().unwrap_or_else(|e| e.into_inner()) &= !key.bit;
                }
                Err(error) => errors.push(error),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

fn edit_if_allowed(
    failure: &Mutex<Option<String>>,
    allowed: Result<(), String>,
    edit: impl FnOnce(),
) {
    match allowed {
        Ok(()) => edit(),
        Err(error) => *failure.lock().unwrap_or_else(|e| e.into_inner()) = Some(error),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ALT, CTRL, SHIFT, browser_keys, dispatch_right_click, edit_if_allowed, hold_modifier_keys,
        strict_input_selections,
    };
    use nsh_core::geometry::{Points, point};
    use serde_json::Value;
    use std::{cell::Cell, sync::Mutex};

    #[test]
    fn page_selection_answers_drop_unrequested_and_inverted_entries() {
        let answered = std::collections::HashMap::from([(3, (2, 7)), (4, (7, 2)), (5, (1, 1))]);
        let strict = strict_input_selections(&[3, 4], answered);
        assert_eq!(strict, std::collections::HashMap::from([(3, (2, 7))]));
    }

    #[test]
    fn refused_edits_leave_the_value_and_report_a_native_failure() {
        for error in [
            "node 7 is read-only",
            "node 7 is disabled",
            "the focused element is not editable",
        ] {
            let value = Cell::new("before");
            let failure = Mutex::new(None);
            edit_if_allowed(&failure, Err(error.into()), || value.set("after"));
            assert_eq!(value.get(), "before");
            assert_eq!(failure.lock().unwrap().take().as_deref(), Some(error));
        }
        let failure = Mutex::new(None);
        let value = Cell::new("");
        edit_if_allowed(&failure, Ok(()), || value.set("after"));
        assert_eq!(value.get(), "after");
        assert!(failure.lock().unwrap().is_none());
    }

    #[test]
    fn keys_a_browser_has_are_sent_as_its_keys() {
        let (_, dom) = browser_keys("mod+b").unwrap();
        assert_eq!(dom, ("b".into(), "KeyB".into()));
        let (_, dom) = browser_keys("shift+enter").unwrap();
        assert_eq!(dom, ("Enter".into(), "Enter".into()));
        // A character is pressed on its key, shifted as the US layout does.
        assert_eq!(browser_keys("x").unwrap().1, ("x".into(), "KeyX".into()));
        assert_eq!(
            browser_keys("shift+8").unwrap().1,
            ("*".into(), "Digit8".into())
        );
        // No key of a browser's keyboard makes it.
        assert!(browser_keys("ctrl+é").is_err());
        assert!(browser_keys("nonsense+++").is_err());
    }

    #[test]
    fn hold_modifier_keys_rolls_back_and_keeps_held_bits_honest() {
        let held = Mutex::new(0);
        let mut events: Vec<(String, String, u64)> = Vec::new();
        let err = hold_modifier_keys(&held, "ctrl+alt+shift", true, |params: Value| {
            let kind = params["type"].as_str().unwrap().to_owned();
            let key = params["key"].as_str().unwrap().to_owned();
            let mods = params["modifiers"].as_u64().unwrap();
            events.push((kind.clone(), key.clone(), mods));
            if kind == "rawKeyDown" && key == "Shift" {
                return Err("cdp failed on shift".into());
            }
            Ok(())
        })
        .unwrap_err();
        assert_eq!(err, "cdp failed on shift");
        assert_eq!(*held.lock().unwrap(), 0);
        assert_eq!(
            events,
            vec![
                ("rawKeyDown".into(), "Control".into(), u64::from(CTRL)),
                ("rawKeyDown".into(), "Alt".into(), u64::from(CTRL | ALT)),
                (
                    "rawKeyDown".into(),
                    "Shift".into(),
                    u64::from(CTRL | ALT | SHIFT)
                ),
                ("keyUp".into(), "Alt".into(), u64::from(CTRL)),
                ("keyUp".into(), "Control".into(), 0),
            ]
        );

        // If rollback keyUp also fails for one key, keep that bit set and
        // still release earlier keys while returning the combined error.
        let held = Mutex::new(0);
        let mut events: Vec<(String, String)> = Vec::new();
        let err = hold_modifier_keys(&held, "ctrl+alt+shift", true, |params: Value| {
            let kind = params["type"].as_str().unwrap().to_owned();
            let key = params["key"].as_str().unwrap().to_owned();
            events.push((kind.clone(), key.clone()));
            if kind == "rawKeyDown" && key == "Shift" {
                return Err("shift down failed".into());
            }
            if kind == "keyUp" && key == "Alt" {
                return Err("alt up failed".into());
            }
            Ok(())
        })
        .unwrap_err();
        assert!(err.contains("shift down failed"), "{err}");
        assert!(err.contains("alt up failed"), "{err}");
        assert_eq!(*held.lock().unwrap(), ALT);
        assert_eq!(
            events,
            vec![
                ("rawKeyDown".into(), "Control".into()),
                ("rawKeyDown".into(), "Alt".into()),
                ("rawKeyDown".into(), "Shift".into()),
                ("keyUp".into(), "Alt".into()),
                ("keyUp".into(), "Control".into()),
            ]
        );
    }

    #[test]
    fn hold_modifier_keys_release_attempts_every_key_and_only_clears_released_bits() {
        let held = Mutex::new(CTRL | ALT | SHIFT);
        let mut released: Vec<String> = Vec::new();
        let err = hold_modifier_keys(&held, "ctrl+alt+shift", false, |params: Value| {
            assert_eq!(params["type"], "keyUp");
            let key = params["key"].as_str().unwrap().to_owned();
            released.push(key.clone());
            if key == "Alt" {
                return Err("alt release failed".into());
            }
            Ok(())
        })
        .unwrap_err();
        assert_eq!(err, "alt release failed");
        assert_eq!(released, vec!["Shift", "Alt", "Control"]);
        assert_eq!(*held.lock().unwrap(), ALT);
    }

    #[test]
    fn dispatch_right_click_propagates_cdp_errors() {
        let at = point(Points(12.0), Points(34.0));
        let mut sent = Vec::new();
        dispatch_right_click(at, CTRL, |params| {
            sent.push((
                params["type"].as_str().unwrap().to_owned(),
                params["button"].as_str().unwrap().to_owned(),
                params["buttons"].as_u64().unwrap(),
                params["modifiers"].as_u64().unwrap(),
            ));
            Ok(())
        })
        .unwrap();
        assert_eq!(
            sent,
            vec![
                ("mouseMoved".into(), "none".into(), 0, u64::from(CTRL)),
                ("mousePressed".into(), "right".into(), 2, u64::from(CTRL)),
                ("mouseReleased".into(), "right".into(), 0, u64::from(CTRL)),
            ]
        );

        for fail_on in ["mouseMoved", "mousePressed", "mouseReleased"] {
            let err = dispatch_right_click(at, 0, |params| {
                if params["type"] == fail_on {
                    Err(format!("cdp failed on {fail_on}"))
                } else {
                    Ok(())
                }
            })
            .unwrap_err();
            assert_eq!(err, format!("cdp failed on {fail_on}"));
        }
    }
}
