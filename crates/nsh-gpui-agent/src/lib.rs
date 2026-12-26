//! Adapter from the shared Native Shell test agent to the GPUI-agent protocol.

#[cfg(all(target_os = "ios", feature = "ios", feature = "dev-surface"))]
pub mod ios;

#[cfg(feature = "dev-agent")]
use std::sync::Mutex;
use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub use gpui_agent::PlatformKind;
use gpui_agent::{
    AgentHost, DispatchResult, HelloAuth, HelloInfo, KeybindingInfo, KeybindingScope, Op,
    PROTOCOL_VERSION, ScreenshotMode, UiNode, UiTree, role, scroll_capture::ScreenshotSpec,
};
use nsh_agent_actions::{
    Agent, KeyModifier as AgentKeyModifier, PressButton as AgentPressButton, PressOptions,
    SemanticKeybinding, SemanticNode,
};
use nsh_core::{
    NodeId,
    geometry::{Point, Points},
};

/// The id of the node a snapshot ends with while the software keyboard
/// shows: role `keyboard`, its bounds the keyboard's frame. Absent while
/// the keyboard is hidden, so `wait_until system-keyboard` waits for the
/// keyboard and `wait_until system-keyboard --absent` for it to go.
pub const SOFTWARE_KEYBOARD_ID: &str = "system-keyboard";

/// The id of the node a snapshot ends with while the platform's own text
/// menu shows over an input (Android's floating toolbar): role `menu`, its
/// kind a state (`selection`, `insertion`, `edit`), a `field: <id>` state
/// naming the input it is over when the platform can tell, its visible items
/// children of role `menuitem` with ids `system-text-menu-<word>` named by
/// a fixed word (`cut`, `copy`, `paste`, `select-all`, …, `other`), none for
/// a masked field, all `system`. Cut, copy, paste and select-all take a
/// press, through the menu ([`nsh_agent_actions::Agent::press_text_menu_item`]);
/// the rest take no action. Absent while no such menu shows.
///
/// The `system-text-menu-` id prefix is reserved: a press on any id that
/// starts with it goes to the menu, so an app must not give a node a
/// `testID` that does.
pub const TEXT_MENU_ID: &str = "system-text-menu";

/// The `hello.features` entry of a host that reports the software keyboard
/// ([`SOFTWARE_KEYBOARD_ID`]) and refuses presses on it.
pub const SOFTWARE_KEYBOARD_FEATURE: &str = "software_keyboard";

/// The `hello.features` entry of a host that aims a press or long press
/// inside its target (`within`, gpui-agent 0.5.0).
pub const PRESS_WITHIN_FEATURE: &str = "press_within";

/// A `within` offset as a point in the target's own frame.
fn within_point(within: &gpui_agent::protocol::PointOffset) -> Point<Points> {
    Point::new(Points(within.x as f32), Points(within.y as f32))
}

/// Wire key modifiers as the action crate's own modifier type.
fn key_modifiers(modifiers: &[gpui_agent::KeyModifier]) -> Vec<AgentKeyModifier> {
    modifiers
        .iter()
        .map(|modifier| match modifier {
            gpui_agent::KeyModifier::Ctrl => AgentKeyModifier::Ctrl,
            gpui_agent::KeyModifier::Shift => AgentKeyModifier::Shift,
            gpui_agent::KeyModifier::Alt => AgentKeyModifier::Alt,
            gpui_agent::KeyModifier::Cmd => AgentKeyModifier::Cmd,
        })
        .collect()
}

/// Wire press fields as the action crate's own press options.
fn press_options(
    button: gpui_agent::PressButton,
    modifiers: &[gpui_agent::KeyModifier],
) -> PressOptions {
    PressOptions::new(
        match button {
            gpui_agent::PressButton::Primary => AgentPressButton::Primary,
            gpui_agent::PressButton::Secondary => AgentPressButton::Secondary,
        },
        key_modifiers(modifiers),
    )
}

/// Native Shell host exposed through GPUI-agent.
#[non_exhaustive]
pub struct NshAgentHost {
    app: String,
    platform: PlatformKind,
    agent: Arc<Agent>,
    token_required: bool,
    screenshot_directory: Option<PathBuf>,
    tab_mode: bool,
}

impl NshAgentHost {
    /// Creates a host. The shared `Agent` must use native-hit-test enforcement.
    pub fn new(
        app: impl Into<String>,
        platform: PlatformKind,
        agent: Arc<Agent>,
    ) -> Result<Self, String> {
        if !agent.requires_native_hit_test() {
            return Err("GPUI-agent requires native hit-test enforcement".into());
        }
        Ok(Self {
            app: app.into(),
            platform,
            agent,
            token_required: false,
            screenshot_directory: None,
            tab_mode: false,
        })
    }

    /// Advertises only the operations supported by a user-opened web tab.
    pub fn with_tab_mode(mut self) -> Self {
        self.tab_mode = true;
        self
    }

    /// Confines screenshot output to a host-owned writable directory.
    pub fn with_screenshot_directory(mut self, directory: impl Into<PathBuf>) -> Self {
        self.screenshot_directory = Some(directory.into());
        self
    }

    fn lookup_node_id(&self, target: &str) -> Result<Option<NodeId>, String> {
        self.agent.settle()?;
        let nodes = self.agent.semantic_nodes()?;
        let ids = stable_ids(&nodes);
        Ok(ids
            .iter()
            .find(|(_, id)| id.as_str() == target)
            .map(|(node, _)| *node))
    }

    fn node_id(&self, target: &str) -> Result<NodeId, String> {
        self.lookup_node_id(target)?
            .ok_or_else(|| format!("target_gone: {target}"))
    }

    fn require_available(&self) -> Result<(), String> {
        if self.agent.native_available() {
            Ok(())
        } else if self.tab_mode {
            Err("no tab has opened the agent's page yet".into())
        } else {
            Err("attached native surface is unavailable".into())
        }
    }

    fn dispatch_available(&mut self, op: &Op) -> Result<DispatchResult, String> {
        // `NshAgentHost::hello().deliveries` advertises only `Semantic`:
        // never silently downgrade a virtual-delivery request to semantic
        // native input.
        if op.delivery().is_virtual()
            || matches!(
                op,
                Op::Replace {
                    delivery: gpui_agent::DeliveryMode::Virtual,
                    ..
                }
            )
        {
            return Err(gpui_agent::virtual_unavailable(
                "this host only supports semantic delivery",
            ));
        }
        // A press on an item of the platform's text menu goes through that
        // menu: it is no view of the app's tree.
        let pressed = match op {
            Op::Click { target, .. } => Some(target.as_str()),
            Op::Press {
                target: Some(target),
                ..
            } => Some(target.as_str()),
            _ => None,
        };
        if let Some(word) = pressed.and_then(text_menu_item_word) {
            if matches!(
                op,
                Op::Press {
                    within: Some(_),
                    ..
                }
            ) {
                return Err(
                    "`within` does not aim inside the platform's text menu: press the item".into(),
                );
            }
            let shaped = match op {
                Op::Click { modifiers, .. } => !modifiers.is_empty(),
                Op::Press {
                    button, modifiers, ..
                } => button.is_secondary() || !modifiers.is_empty(),
                _ => false,
            };
            if shaped {
                return Err("the platform's text menu takes only plain primary presses".into());
            }
            return self
                .agent
                .press_text_menu_item(word)
                .map(|()| DispatchResult::empty());
        }
        match op {
            Op::Click {
                target, modifiers, ..
            } => self
                .agent
                .press_node_reporting_scrolls_with_options(
                    self.node_id(target)?,
                    &press_options(gpui_agent::PressButton::Primary, modifiers),
                )
                .map(|scrolled| {
                    if scrolled == 0 {
                        DispatchResult::empty()
                    } else {
                        DispatchResult::json(serde_json::json!({"scrolled": scrolled}))
                    }
                }),
            Op::Type { target, text, .. } => self
                .agent
                .type_node(self.node_id(target)?, text)
                .map(|()| DispatchResult::empty()),
            Op::SetValue { target, value, .. } => self
                .agent
                .set_value_node(self.node_id(target)?, value)
                .map(|()| DispatchResult::empty()),
            Op::Shutdown => Err(
                "shutdown is unsupported for an attached app; stop the host process instead".into(),
            ),
            Op::Key {
                target,
                key,
                modifiers,
                ..
            } => self
                .agent
                .key_node_with_modifiers(self.node_id(target)?, key, &key_modifiers(modifiers))
                .map(|()| DispatchResult::empty()),
            Op::Invoke { name, args } => self.invoke(name, args),
            Op::Press {
                target,
                x,
                y,
                within,
                button,
                modifiers,
                ..
            } => {
                let options = press_options(*button, modifiers);
                match (target, within, x, y) {
                    (Some(target), Some(within), _, _) => self
                        .agent
                        .press_node_within_with_options(
                            self.node_id(target)?,
                            within_point(within),
                            &options,
                        )
                        .map(|()| DispatchResult::empty()),
                    (Some(target), None, _, _) => self
                        .agent
                        .press_node_reporting_scrolls_with_options(self.node_id(target)?, &options)
                        .map(|scrolled| {
                            if scrolled == 0 {
                                DispatchResult::empty()
                            } else {
                                DispatchResult::json(serde_json::json!({"scrolled": scrolled}))
                            }
                        }),
                    (None, Some(_), _, _) => Err("`within` needs a target".into()),
                    (None, None, Some(x), Some(y)) => self
                        .agent
                        .press_at_with_options(
                            Point::new(Points(*x as f32), Points(*y as f32)),
                            &options,
                        )
                        .map(|()| DispatchResult::empty()),
                    _ => Err("press needs target or x and y".into()),
                }
            }
            Op::Scroll { .. } | Op::Hover { .. } | Op::Drag { .. } | Op::Viewport { .. } => {
                match op.legacy_invoke() {
                    Some(Op::Invoke { name, args }) => self.invoke(&name, &args),
                    _ => Err(gpui_agent::unsupported_op("this operation")),
                }
            }
            Op::LongPress {
                target,
                x,
                y,
                within,
                duration_ms,
                ..
            } => {
                let hold = duration_ms.map(|ms| std::time::Duration::from_millis(ms.min(10_000)));
                match (target, x, y) {
                    (Some(target), _, _) => match within {
                        Some(within) => self.agent.long_press_node_within(
                            self.node_id(target)?,
                            within_point(within),
                            hold,
                        )?,
                        None => self.agent.long_press_node(self.node_id(target)?, hold)?,
                    },
                    (None, _, _) if within.is_some() => {
                        return Err("`within` needs a target".into());
                    }
                    (None, Some(x), Some(y)) => self
                        .agent
                        .long_press_at(Point::new(Points(*x as f32), Points(*y as f32)), hold)?,
                    _ => return Err("long_press needs target or x and y".into()),
                }
                Ok(DispatchResult::empty())
            }
            Op::Paste { target, text } => self
                .agent
                .paste_node(self.node_id(target)?, text)
                .map(|()| DispatchResult::empty()),
            Op::System {
                action: gpui_agent::SystemAction::Back,
                ..
            } => self.agent.back().map(|()| DispatchResult::empty()),
            Op::System {
                action: gpui_agent::SystemAction::Rotate,
                value,
            } => {
                let landscape = match value.as_deref() {
                    Some("landscape") => true,
                    Some("portrait") => false,
                    _ => {
                        return Err("system rotate value must be `portrait` or `landscape`".into());
                    }
                };
                self.agent
                    .rotate(landscape)
                    .map(|()| DispatchResult::empty())
            }
            Op::System {
                action: gpui_agent::SystemAction::KeyboardShow,
                ..
            } => self.agent.keyboard(true).map(|()| DispatchResult::empty()),
            Op::System {
                action: gpui_agent::SystemAction::KeyboardHide,
                ..
            } => self.agent.keyboard(false).map(|()| DispatchResult::empty()),
            Op::System {
                action: gpui_agent::SystemAction::Background,
                ..
            } => self.agent.background().map(|()| DispatchResult::empty()),
            Op::System {
                action: gpui_agent::SystemAction::Foreground,
                ..
            } => self.agent.foreground().map(|()| DispatchResult::empty()),
            Op::Swipe {
                target,
                direction,
                distance,
            } => self.swipe(target.as_deref(), *direction, *distance),
            Op::Keybinding { .. } => {
                let bindings = self.keybindings();
                let entry =
                    gpui_agent::authorize_keybinding_op(op, &bindings, self.is_app_focused())?;
                self.agent
                    .fire_keybinding(&entry.id)
                    .map(|()| DispatchResult::empty())
            }
            _ => Err("operation is handled by the GPUI-agent dispatcher".into()),
        }
    }
}

impl AgentHost for NshAgentHost {
    fn hello(&self) -> HelloInfo {
        HelloInfo {
            protocol: PROTOCOL_VERSION,
            app: self.app.clone(),
            platform: self.platform,
            os: std::env::consts::OS.into(),
            ready: self.agent.native_available()
                && self.agent.has_rendered_batch().unwrap_or(false)
                && self.agent.semantic_nodes().is_ok()
                && self.agent.native_available()
                && self.agent.native_laid_out().is_ok(),
            deliveries: vec![gpui_agent::DeliveryMode::Semantic],
            auth: if self.token_required {
                HelloAuth::Required
            } else {
                HelloAuth::None
            },
            bundle_id: None,
            executable: None,
            features: self.features(),
            framework: Some("nsh".into()),
            device: Some(self.device()),
        }
    }

    fn snapshot(&self) -> UiTree {
        let _ = self.agent.take_native_failure();
        if !self.agent.native_available()
            || !matches!(self.agent.has_rendered_batch(), Ok(true))
            || self.agent.native_laid_out().is_err()
        {
            return UiTree {
                app: self.app.clone(),
                platform: self.platform,
                ready: false,
                nodes: Vec::new(),
                rev: None,
            };
        }
        // The keyboard first: once it has settled, the tree is laid out for it.
        let keyboard = self.agent.keyboard_frame();
        let Ok(nodes) = self.agent.semantic_nodes() else {
            return UiTree {
                app: self.app.clone(),
                platform: self.platform,
                ready: false,
                nodes: Vec::new(),
                rev: None,
            };
        };
        let index = SnapshotIndex::new(&nodes, self.agent.as_ref());
        let mut roots: Vec<UiNode> = nodes
            .iter()
            .filter(|node| {
                node.parent
                    .is_none_or(|parent| !index.known.contains_key(&parent))
            })
            .map(|node| ui_node(node, &index, self.agent.as_ref()))
            .collect();
        if let Ok(Some(frame)) = keyboard {
            roots.push(keyboard_node(frame));
        }
        if let Some(menu) = self.agent.native_text_menu() {
            roots.push(text_menu_node(&menu, &index));
        }
        // A resize or a failed call while the nodes were read.
        if !self.agent.native_available()
            || self.agent.native_laid_out().is_err()
            || self.agent.take_native_failure().is_some()
        {
            return UiTree {
                app: self.app.clone(),
                platform: self.platform,
                ready: false,
                nodes: Vec::new(),
                rev: None,
            };
        }
        UiTree {
            app: self.app.clone(),
            platform: self.platform,
            ready: true,
            nodes: roots,
            rev: None,
        }
    }

    fn dispatch(&mut self, op: &Op) -> Result<DispatchResult, String> {
        self.require_available()?;
        let _ = self.agent.take_native_failure();
        let _ = self.agent.take_scrolls();
        let result =
            self.dispatch_available(op)
                .map_err(|error| match self.agent.semantic_nodes() {
                    Ok(nodes) => name_occluder(error, &nodes),
                    Err(_) => error,
                });
        // Any verb may have scrolled its target clear of a cover first: the result says how often, whatever ran.
        let result = result.map(|result| with_scrolls(result, self.agent.take_scrolls()));
        if let Some(failure) = self.agent.take_native_failure() {
            return Err(failure);
        }
        if self.agent.native_available() {
            result
        } else {
            Err("attached native surface is unavailable".into())
        }
    }

    fn screenshot(&self, spec: ScreenshotSpec<'_>) -> Result<DispatchResult, String> {
        self.require_available()?;
        spec.validate_request()?;
        if self.tab_mode {
            return Err(gpui_agent::screenshot_unavailable(
                "a tab nsh does not control cannot be captured",
            ));
        }
        if spec.mode != ScreenshotMode::Viewport {
            return Err(gpui_agent::screenshot_unavailable(
                "scrolled capture is unsupported",
            ));
        }
        let path = gpui_agent::require_screenshot_path(spec.path)?;
        let png = match spec.target {
            // A viewport target names a window or any node in it; `scrolled`
            // keeps the upstream meaning and is refused above.
            Some(target) => match self.lookup_node_id(target)? {
                Some(id) => self.agent.native_window_screenshot(id)?,
                None => self.agent.native_named_window_screenshot(target)?,
            },
            None => self.agent.native_screenshot()?,
        };
        self.require_available()?;
        match &self.screenshot_directory {
            Some(directory) => gpui_agent::write_png_in(path, &png, directory),
            None => gpui_agent::write_png(path, &png),
        }
        .map(DispatchResult::json)
    }

    fn revision(&self) -> Option<u64> {
        None
    }

    fn keybindings(&self) -> Vec<KeybindingInfo> {
        if !self.agent.native_available() {
            return Vec::new();
        }
        self.agent
            .semantic_keybindings()
            .unwrap_or_default()
            .iter()
            .map(keybinding_info)
            .collect()
    }

    fn is_app_focused(&self) -> bool {
        self.agent.app_focused()
    }
}

impl NshAgentHost {
    /// The feature-gated operations this platform's agent delivers. A
    /// phone has no pointer to hover and no window to resize; a swipe is a
    /// touch gesture.
    fn features(&self) -> Vec<String> {
        let mut names: Vec<&str> = if self.tab_mode {
            vec![
                "press",
                "scroll",
                "hover",
                "drag",
                "long_press",
                "system.back",
            ]
        } else {
            match self.platform {
                PlatformKind::Mobile => vec![
                    "press",
                    "scroll",
                    "drag",
                    "swipe",
                    "long_press",
                    "system.back",
                ],
                PlatformKind::Web => vec![
                    "press",
                    "scroll",
                    "hover",
                    "drag",
                    "long_press",
                    "paste",
                    "viewport",
                ],
                _ => vec!["press", "scroll", "hover", "drag", "paste", "viewport"],
            }
        };
        if !self.tab_mode
            && matches!(self.platform, PlatformKind::Mobile)
            && self.agent.keyboard_known()
        {
            names.push(SOFTWARE_KEYBOARD_FEATURE);
        }
        if !self.tab_mode && matches!(self.platform, PlatformKind::Mobile) {
            // Every mobile driver supports paste; the OS gates below are
            // about the driver's own platform — the iOS driver runs on the
            // macOS host, so cfg!(ios) is never true here.
            names.push("paste");
            if cfg!(target_os = "android") {
                names.extend([
                    "system.rotate",
                    "system.keyboard_show",
                    "system.keyboard_hide",
                    "system.background",
                    "system.foreground",
                ]);
            } else if cfg!(target_os = "ios") {
                names.extend(["system.keyboard_show", "system.keyboard_hide"]);
            }
        }
        if self.agent.supports_secondary_press() {
            names.push(gpui_agent::protocol::SECONDARY_PRESS_FEATURE);
        }
        if self.agent.supports_pointer_modifiers() && self.agent.supports_key_modifiers() {
            names.push(gpui_agent::protocol::MODIFIERS_FEATURE);
        }
        // Every platform aims inside a target (`within`) and answers state
        // assertions: gpui-agent's own assert matches `UiNode.states`.
        names.extend([
            PRESS_WITHIN_FEATURE,
            gpui_agent::protocol::ASSERT_STATES_FEATURE,
        ]);
        names.iter().map(|name| (*name).to_string()).collect()
    }

    fn device(&self) -> gpui_agent::DeviceInfo {
        let viewport = self.agent.native_viewport();
        let (width, height) = (f64::from(viewport.width.0), f64::from(viewport.height.0));
        let known = width > 0.0 && height > 0.0;
        let form_factor = match self.platform {
            PlatformKind::Mobile => "phone",
            PlatformKind::Web => "browser",
            _ => "desktop",
        };
        let orientation = if width > height {
            "landscape"
        } else {
            "portrait"
        };
        let input_source = if self.tab_mode {
            "synthetic"
        } else {
            "trusted"
        };
        gpui_agent::DeviceInfo {
            form_factor: Some(form_factor.into()),
            width: known.then_some(width),
            height: known.then_some(height),
            orientation: known.then(|| orientation.into()),
            input: Some(input_source.into()),
            ..Default::default()
        }
    }

    /// A swipe is a touch drag: across the node, or from the centre of the
    /// surface when no node is named.
    fn swipe(
        &self,
        target: Option<&str>,
        direction: gpui_agent::SwipeDirection,
        distance: Option<f64>,
    ) -> Result<DispatchResult, String> {
        let explicit = match distance {
            Some(distance) if distance.is_finite() && distance > 0.0 => Some(distance as f32),
            Some(_) => return Err("swipe distance must be finite and positive".into()),
            None => None,
        };
        let direction = match direction {
            gpui_agent::SwipeDirection::Up => nsh_agent_actions::SwipeDirection::Up,
            gpui_agent::SwipeDirection::Down => nsh_agent_actions::SwipeDirection::Down,
            gpui_agent::SwipeDirection::Left => nsh_agent_actions::SwipeDirection::Left,
            gpui_agent::SwipeDirection::Right => nsh_agent_actions::SwipeDirection::Right,
        };
        match target {
            Some(target) => {
                let id = self.node_id(target)?;
                self.agent.swipe_node(id, direction, explicit)?;
            }
            // The default distance is picked inside the agent, from the same
            // checked origin and viewport the drag itself uses.
            None => {
                let viewport = self.agent.native_viewport();
                let (width, height) = (viewport.width.0, viewport.height.0);
                self.agent.swipe_at(
                    Point::new(Points(width / 2.0), Points(height / 2.0)),
                    direction,
                    explicit,
                )?;
            }
        }
        Ok(DispatchResult::empty())
    }

    fn invoke(&self, name: &str, args: &serde_json::Value) -> Result<DispatchResult, String> {
        let target = |name: &str| {
            args.get(name)
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| format!("invoke `{name}` requires a string target"))
                .and_then(|target| self.node_id(target))
        };
        match name {
            "press" => {
                let shaped_button = args
                    .get("button")
                    .is_some_and(|button| button.as_str() != Some("primary"));
                let shaped_modifiers = args.get("modifiers").is_some_and(|modifiers| {
                    modifiers
                        .as_array()
                        .is_none_or(|modifiers| !modifiers.is_empty())
                });
                if shaped_button || shaped_modifiers {
                    return Err(
                        "unsupported_op: invoke `press` cannot carry a secondary button or modifiers"
                            .into(),
                    );
                }
                if args.get("target").is_some() {
                    let scrolled = self.agent.press_node_reporting_scrolls(target("target")?)?;
                    if scrolled != 0 {
                        return Ok(DispatchResult::json(
                            serde_json::json!({"scrolled": scrolled}),
                        ));
                    }
                } else {
                    self.agent.press_at(
                        optional_point(args)?.ok_or("invoke `press` needs x and y or target")?,
                    )?;
                }
                Ok(DispatchResult::empty())
            }
            "scroll" => {
                let dx = number_arg(args, "dx")?;
                let dy = number_arg(args, "dy")?;
                if number_arg(args, "momentum")? != 0.0 {
                    return Err("scroll momentum is unsupported".into());
                }
                let delta = Point::new(Points(dx), Points(dy));
                if args.get("target").is_some() {
                    let id = target("target")?;
                    if !self
                        .agent
                        .semantic_nodes()?
                        .iter()
                        .any(|node| node.id == id && node.scroll)
                    {
                        return Err(format!("node {id} is not scrollable"));
                    }
                    self.agent.scroll_node(id, delta)?;
                } else {
                    self.agent.scroll_at(
                        optional_point(args)?.ok_or("invoke `scroll` needs x and y or target")?,
                        delta,
                    )?;
                }
                Ok(DispatchResult::empty())
            }
            "hover" => {
                if args.get("target").is_some() {
                    self.agent.hover_node(target("target")?)?;
                } else {
                    self.agent.hover_at(
                        optional_point(args)?.ok_or("invoke `hover` needs x and y or target")?,
                    )?;
                }
                Ok(DispatchResult::empty())
            }
            "drag" => {
                if args.get("from").is_some() || args.get("to").is_some() {
                    self.agent.drag_nodes(target("from")?, target("to")?)?;
                } else if args.get("target").is_some() {
                    let id = target("target")?;
                    let dx = number_arg(args, "dx")?;
                    let dy = number_arg(args, "dy")?;
                    self.agent.drag_node_by(
                        id,
                        optional_point(args)?,
                        Point::new(Points(dx), Points(dy)),
                    )?;
                } else {
                    let origin =
                        optional_point(args)?.ok_or("invoke `drag` needs x and y or target")?;
                    let dx = number_arg(args, "dx")?;
                    let dy = number_arg(args, "dy")?;
                    self.agent.drag_at(
                        origin,
                        Point::new(Points(origin.x.0 + dx), Points(origin.y.0 + dy)),
                    )?;
                }
                Ok(DispatchResult::empty())
            }
            "viewport" => {
                let (width, height) = viewport_size(args)?;
                self.agent.resize_viewport(Points(width), Points(height))?;
                Ok(DispatchResult::json(serde_json::json!({
                    "width": self.agent.native_viewport().width.0,
                    "height": self.agent.native_viewport().height.0,
                })))
            }
            _ => Err(format!("invoke `{name}` is unsupported")),
        }
    }
}

fn viewport_size(args: &serde_json::Value) -> Result<(f32, f32), String> {
    let preset = args.get("preset").and_then(serde_json::Value::as_str);
    let size = match preset {
        Some("phone") => Some((390.0, 844.0)),
        Some("tablet") => Some((820.0, 1180.0)),
        Some("laptop") => Some((1280.0, 800.0)),
        Some("desktop") => Some((1440.0, 900.0)),
        Some(other) => return Err(format!("unknown viewport preset `{other}`")),
        None => None,
    };
    let (width, height) = size.unwrap_or_else(|| {
        (
            args.get("width")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or_default() as f32,
            args.get("height")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or_default() as f32,
        )
    });
    if !width.is_finite() || width <= 0.0 || !height.is_finite() || height <= 0.0 {
        return Err("viewport width and height must be finite and positive".into());
    }
    Ok((width, height))
}

fn number_arg(args: &serde_json::Value, name: &str) -> Result<f32, String> {
    let Some(value) = args.get(name) else {
        return Ok(0.0);
    };
    let number = value
        .as_f64()
        .ok_or_else(|| format!("invoke `{name}` must be a finite number"))?;
    let number = number as f32;
    if !number.is_finite() {
        return Err(format!("invoke `{name}` must be a finite number"));
    }
    Ok(number)
}

fn optional_point(args: &serde_json::Value) -> Result<Option<Point<Points>>, String> {
    match (args.get("x"), args.get("y")) {
        (None, None) => Ok(None),
        (Some(_), Some(_)) => Ok(Some(Point::new(
            Points(number_arg(args, "x")?),
            Points(number_arg(args, "y")?),
        ))),
        _ => Err("invoke coordinates require both x and y".into()),
    }
}

/// An `occluded_by: <id>` refusal with the occluder named as a snapshot
/// names it, and by the view a press there goes to: `occluded_by: pill (its
/// n6)` when node 6 is an icon in the pressable `pill`. Any other error, or
/// an occluder the tree does not know, is returned as it is.
fn name_occluder(error: String, nodes: &[SemanticNode]) -> String {
    let Some(rest) = error.strip_prefix("occluded_by: ") else {
        return error;
    };
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let Ok(hit) = rest[..digits].parse::<NodeId>() else {
        return error;
    };
    let ids = stable_ids(nodes);
    let Some(leaf) = ids.get(&hit) else {
        return error;
    };
    let owner = nsh_agent_actions::occluder_press_owner(nodes, hit);
    let named = match ids.get(&owner) {
        Some(owner_id) if owner != hit => format!("{owner_id} (its {leaf})"),
        _ => leaf.clone(),
    };
    format!("occluded_by: {named}{}", &rest[digits..])
}

/// `result` with `"scrolled": n` when the request scrolled an occluded target clear `n` times (#28). An object result
/// gains the field (a press already carrying it keeps its own); no result becomes `{"scrolled": n}`. A result of
/// another shape is left as it is: no verb that can scroll answers one.
fn with_scrolls(result: DispatchResult, scrolled: usize) -> DispatchResult {
    if scrolled == 0 {
        return result;
    }
    match result.value {
        None => DispatchResult::json(serde_json::json!({ "scrolled": scrolled })),
        Some(serde_json::Value::Object(mut fields)) => {
            fields
                .entry("scrolled")
                .or_insert_with(|| serde_json::json!(scrolled));
            DispatchResult::json(serde_json::Value::Object(fields))
        }
        Some(other) => DispatchResult::json(other),
    }
}

fn stable_ids(nodes: &[SemanticNode]) -> HashMap<NodeId, String> {
    let bases: Vec<String> = nodes
        .iter()
        .map(|node| {
            node.test_id
                .as_deref()
                .filter(|test_id| !test_id.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("n{}", node.id))
        })
        .collect();
    let mut counts = HashMap::new();
    for base in &bases {
        *counts.entry(base.clone()).or_insert(0usize) += 1;
    }
    // The `base#id` form of every node: a base equal to another node's
    // gets the form too. (Never a node's own: `base#id` is longer than
    // `base`, so the other node's base differs as well.)
    let generated: HashSet<String> = nodes
        .iter()
        .zip(&bases)
        .map(|(node, base)| format!("{base}#{}", node.id))
        .collect();
    let mut used = HashSet::new();
    nodes
        .iter()
        .zip(bases.iter().cloned())
        .map(|(node, base)| {
            let generated_by_other = generated.contains(&base);
            let mut id = if counts[&base] == 1 && !generated_by_other {
                base.clone()
            } else {
                format!("{base}#{}", node.id)
            };
            if !used.insert(id.clone()) {
                id = format!("{id}#{}", node.id);
                let mut suffix = 2;
                while !used.insert(id.clone()) {
                    id = format!("{id}#{suffix}");
                    suffix += 1;
                }
            }
            (node.id, id)
        })
        .collect()
}

/// One semantic tree's lookups for a snapshot, built once: nodes,
/// children and native bounds by id, so that the snapshot neither asks the
/// scene for the tree again nor searches it per node.
struct SnapshotIndex<'a> {
    known: HashMap<NodeId, &'a SemanticNode>,
    children: HashMap<NodeId, Vec<&'a SemanticNode>>,
    bounds: HashMap<NodeId, nsh_core::geometry::Bounds<Points>>,
    ids: HashMap<NodeId, String>,
    viewport: nsh_core::geometry::Size<Points>,
    /// The inputs' selections, read from the platform once per snapshot.
    selections: HashMap<NodeId, (u32, u32)>,
}

impl<'a> SnapshotIndex<'a> {
    fn new(nodes: &'a [SemanticNode], agent: &Agent) -> Self {
        let mut children: HashMap<NodeId, Vec<&SemanticNode>> = HashMap::new();
        for node in nodes {
            if let Some(parent) = node.parent {
                children.entry(parent).or_default().push(node);
            }
        }
        Self {
            known: nodes.iter().map(|node| (node.id, node)).collect(),
            children,
            bounds: nodes
                .iter()
                .filter_map(|node| Some((node.id, agent.node_native_bounds_in(node, nodes)?)))
                .collect(),
            ids: stable_ids(nodes),
            viewport: agent.native_viewport(),
            selections: {
                let inputs: Vec<NodeId> = nodes
                    .iter()
                    .filter(|node| node.input)
                    .map(|node| node.id)
                    .collect();
                if inputs.is_empty() {
                    HashMap::new()
                } else {
                    agent.native_input_selections(&inputs)
                }
            },
        }
    }
}

/// The snapshot's node for the platform's text menu ([`TEXT_MENU_ID`]):
/// not one of the app's views, so it and its items take no action. Its
/// bounds stay zero: the platform does not say where it floats.
fn text_menu_node(menu: &nsh_agent_actions::TextMenu, index: &SnapshotIndex<'_>) -> UiNode {
    let mut node = UiNode::new(TEXT_MENU_ID, "menu", "Text menu");
    node.enabled = false;
    node.states
        .extend(["system".to_owned(), menu.kind.to_owned()]);
    // The input it is over, by the id a recipe names it with.
    if let Some(field) = menu.field.and_then(|id| index.ids.get(&id)) {
        node.states.push(format!("field: {field}"));
    }
    node.children = text_menu_item_ids(&menu.items)
        .into_iter()
        .zip(&menu.items)
        .map(|(id, word)| {
            let mut item = UiNode::new(id, "menuitem", word);
            // Pressed through the menu itself ([`Agent::press_text_menu_item`]).
            item.enabled = nsh_agent_actions::TextMenu::pressable(word);
            item.states.push("system".into());
            item
        })
        .collect();
    node
}

/// The ids of a text menu's items: `system-text-menu-<word>`, a word that
/// comes again (`other`) numbered from its second (`-other-2`), so a press
/// names the item it means whatever moved in the menu meanwhile.
fn text_menu_item_ids(items: &[String]) -> Vec<String> {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    items
        .iter()
        .map(|word| {
            let n = seen.entry(word.as_str()).or_insert(0);
            *n += 1;
            if *n == 1 {
                format!("{TEXT_MENU_ID}-{word}")
            } else {
                format!("{TEXT_MENU_ID}-{word}-{n}")
            }
        })
        .collect()
}

/// The word of the text menu item `target` names (`system-text-menu-copy`
/// gives `copy`), for a press on it.
fn text_menu_item_word(target: &str) -> Option<&str> {
    target
        .strip_prefix(TEXT_MENU_ID)?
        .strip_prefix('-')
        .filter(|word| !word.is_empty())
}

/// The snapshot's node for the software keyboard showing at `frame`: not
/// one of the app's views, so it takes no action (`enabled: false`).
fn keyboard_node(frame: nsh_core::geometry::Bounds<Points>) -> UiNode {
    let mut node = UiNode::new(SOFTWARE_KEYBOARD_ID, "keyboard", "Software keyboard");
    node.enabled = false;
    node.bounds = gpui_agent::Bounds {
        x: frame.origin.x.0,
        y: frame.origin.y.0,
        w: frame.size.width.0,
        h: frame.size.height.0,
    };
    node.states.push("system".into());
    node
}

/// The tree state naming an input's selection: `selection: <start>-<end>`
/// in UTF-16 code units, start first whichever way it was made (the
/// direction is dropped), equal ends for a bare caret.
fn selection_state(start: u32, end: u32) -> String {
    format!("selection: {start}-{end}")
}

fn ui_node(node: &SemanticNode, index: &SnapshotIndex<'_>, agent: &Agent) -> UiNode {
    let mut name = node
        .label
        .clone()
        .or_else(|| node.value.clone())
        .or_else(|| node.test_id.clone())
        .unwrap_or_default();
    if node.grouped {
        name.push_str(" [grouped]");
    }
    if let Some(hint) = &node.hint {
        if !name.is_empty() {
            name.push_str(" — ");
        }
        name.push_str("hint: ");
        name.push_str(hint);
    }
    let role = match node.role.as_str() {
        "button" => role::BUTTON,
        "textbox" => role::TEXTBOX,
        "scroll" => role::SCROLL,
        "text" => role::NOTE,
        _ => node.role.as_str(),
    };
    let mut result = UiNode::new(
        index
            .ids
            .get(&node.id)
            .cloned()
            .unwrap_or_else(|| format!("n{}", node.id)),
        role,
        name,
    );
    result.enabled = node.enabled;
    // The scene already masks a masked input's value; the native text is
    // masked the same way: a bullet per character, never the text.
    let masked = node.states.iter().any(|state| state == "masked");
    result.value = agent
        .native_input_text(node.id)
        .map(|text| {
            if masked {
                "\u{2022}".repeat(text.chars().count())
            } else {
                text
            }
        })
        .or_else(|| node.value.clone());
    if let Some(bounds) = index.bounds.get(&node.id) {
        result.bounds = gpui_agent::Bounds {
            x: bounds.origin.x.0,
            y: bounds.origin.y.0,
            w: bounds.size.width.0,
            h: bounds.size.height.0,
        };
    }
    result.visible = visible_in_viewport(node, index);
    result.checked = node.states.iter().find_map(|state| match state.as_str() {
        "checked" => Some(true),
        "unchecked" => Some(false),
        _ => None,
    });
    result.states.clone_from(&node.states);
    if let Some(hint) = &node.hint {
        result.states.push(format!("hint: {hint}"));
    }
    if node.grouped {
        result.states.push("grouped".into());
    }
    if !node.enabled && !result.states.iter().any(|state| state == "disabled") {
        result.states.push("disabled".into());
    }
    if node.selected && !result.states.iter().any(|state| state == "selected") {
        result.states.push("selected".into());
    }
    // Where the input's selection is, as the platform holds it: a state a
    // 0.4 reader already parses and a recipe can assert (`selection: 0-9`,
    // equal ends for a bare caret). Offsets only, so a masked field gives
    // away no more than its bullets do.
    if node.input
        && let Some(&(start, end)) = index.selections.get(&node.id)
    {
        result.states.push(selection_state(start, end));
    }
    result.children = index
        .children
        .get(&node.id)
        .into_iter()
        .flatten()
        .map(|child| ui_node(child, index, agent))
        .collect();
    result
}

fn visible_in_viewport(node: &SemanticNode, index: &SnapshotIndex<'_>) -> bool {
    let Some(bounds) = index.bounds.get(&node.id) else {
        return false;
    };
    let viewport = index.viewport;
    let (mut x0, mut y0, mut x1, mut y1) = (0.0_f32, 0.0_f32, viewport.width.0, viewport.height.0);
    let mut parent = if node.modal { None } else { node.parent };
    while let Some(id) = parent {
        let Some(ancestor) = index.known.get(&id) else {
            return false;
        };
        if ancestor.clipping {
            let Some(clip) = index.bounds.get(&id) else {
                return false;
            };
            x0 = x0.max(clip.origin.x.0);
            y0 = y0.max(clip.origin.y.0);
            x1 = x1.min(clip.origin.x.0 + clip.size.width.0);
            y1 = y1.min(clip.origin.y.0 + clip.size.height.0);
        }
        if ancestor.modal {
            break;
        }
        parent = ancestor.parent;
    }
    x0 < x1
        && y0 < y1
        && bounds.origin.x.0 < x1
        && x0 < bounds.origin.x.0 + bounds.size.width.0
        && bounds.origin.y.0 < y1
        && y0 < bounds.origin.y.0 + bounds.size.height.0
}

fn keybinding_info(binding: &SemanticKeybinding) -> KeybindingInfo {
    let chord = binding.chord.replace('+', "-");
    let scope = if binding.menu_path.is_some() {
        KeybindingScope::Global
    } else {
        KeybindingScope::Focused
    };
    let label = binding
        .label
        .as_deref()
        .unwrap_or(&binding.id)
        .to_ascii_lowercase();
    let dangerous_label = [
        "quit", "exit", "delete", "remove", "reset", "restart", "sign out",
    ]
    .iter()
    .any(|word| label.contains(word));
    let mut entry = KeybindingInfo::new(&binding.id, chord, scope, dangerous_label);
    entry.dangerous |= gpui_agent::binding_is_dangerous(&entry);
    entry
}

/// Validates the worker's bind address and token without opening a socket.
pub fn validate_worker_config(addr: SocketAddr, token: &str) -> Result<(), String> {
    gpui_agent::ensure_loopback(addr).map_err(|error| error.to_string())?;
    if token.trim().is_empty() {
        return Err("worker token must not be empty".into());
    }
    Ok(())
}

/// Bound worker lifecycle. Dropping it requests shutdown without blocking.
#[non_exhaustive]
pub struct WorkerHandle {
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
}

impl WorkerHandle {
    /// The address selected by the operating system.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Whether it still serves: not once its accept loop ended or a
    /// shutdown was requested (a client's `shutdown` request sets that too).
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire) && !self.shutdown.load(Ordering::Acquire)
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
    }
}

/// Starts a loopback-only worker with upstream GPUI-agent authentication.
#[cfg(feature = "dev-agent")]
pub fn spawn_worker(
    addr: SocketAddr,
    token: String,
    mut host: NshAgentHost,
) -> Result<WorkerHandle, String> {
    validate_worker_config(addr, &token)?;
    host.token_required = true;
    let listener = std::net::TcpListener::bind(addr).map_err(|error| error.to_string())?;
    let local_addr = listener.local_addr().map_err(|error| error.to_string())?;
    let shutdown = Arc::new(AtomicBool::new(false));
    let running = Arc::new(AtomicBool::new(true));
    let serving = running.clone();
    let serve_shutdown = shutdown.clone();
    let thread = std::thread::Builder::new()
        .name("nsh-gpui-agent".into())
        .spawn(move || {
            serve_worker(listener, token, Arc::new(Mutex::new(host)), serve_shutdown);
            serving.store(false, Ordering::Release);
        })
        .map_err(|error| error.to_string())?;
    drop(thread);
    Ok(WorkerHandle {
        addr: local_addr,
        shutdown,
        running,
    })
}

/// Serves `host` on `listener` the way `AgentServer::serve_host` does — the
/// same auth challenge, one dispatch thread per connection, `Op::Shutdown`
/// and confirmed quit handling — except shutdown also stops established
/// connections: each connection loop re-checks the flag between requests,
/// and the accept loop closes every live stream when it ends. gpui-agent
/// 0.3.0's `serve_host` checks the flag only while accepting, so a client
/// connected before a `WorkerHandle` drop kept dispatching.
#[cfg(feature = "dev-agent")]
fn serve_worker(
    listener: std::net::TcpListener,
    token: String,
    host: Arc<Mutex<NshAgentHost>>,
    shutdown: Arc<AtomicBool>,
) {
    use std::net::TcpStream;
    use std::sync::atomic::AtomicU64;

    let _published = listener.local_addr().ok().and_then(|addr| {
        let app = host
            .lock()
            .map(|guard| guard.hello().app)
            .unwrap_or_default();
        gpui_agent::discovery::publish_current(addr, &app).ok()
    });
    let limits = gpui_agent::ServerLimits::default();
    listener.set_nonblocking(true).ok();
    let inflight = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let next_connection = Arc::new(AtomicU64::new(0));
    let live: Arc<Mutex<HashMap<u64, TcpStream>>> = Arc::new(Mutex::new(HashMap::new()));
    while !shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                if inflight.fetch_add(1, Ordering::SeqCst) >= limits.max_connections {
                    inflight.fetch_sub(1, Ordering::SeqCst);
                    drop(stream);
                    continue;
                }
                let connection = next_connection.fetch_add(1, Ordering::SeqCst);
                if let Ok(clone) = stream.try_clone() {
                    live.lock().expect("live streams").insert(connection, clone);
                }
                let host = host.clone();
                let token = token.clone();
                let shutdown = shutdown.clone();
                let inflight = inflight.clone();
                let live = live.clone();
                let limits = limits.clone();
                std::thread::spawn(move || {
                    // The slot frees on unwind too: a panicking handler must
                    // not pin the connection or its slot forever.
                    struct Guard {
                        live: Arc<Mutex<HashMap<u64, TcpStream>>>,
                        inflight: Arc<std::sync::atomic::AtomicUsize>,
                        connection: u64,
                    }
                    impl Drop for Guard {
                        fn drop(&mut self) {
                            self.live
                                .lock()
                                .expect("live streams")
                                .remove(&self.connection);
                            self.inflight.fetch_sub(1, Ordering::SeqCst);
                        }
                    }
                    let _guard = Guard {
                        live,
                        inflight,
                        connection,
                    };
                    serve_worker_stream(stream, host, &token, &shutdown, &limits);
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(_) => break,
        }
    }
    // Established connections end now rather than at their next read
    // timeout; their threads exit as their blocked reads fail.
    for stream in live.lock().expect("live streams").values() {
        let _ = stream.shutdown(std::net::Shutdown::Both);
    }
}

/// One worker connection's request loop: identical to gpui-agent's
/// `handle_stream_host` but it stops as soon as shutdown is requested.
#[cfg(feature = "dev-agent")]
fn serve_worker_stream(
    stream: std::net::TcpStream,
    host: Arc<Mutex<NshAgentHost>>,
    token: &str,
    shutdown: &Arc<AtomicBool>,
    limits: &gpui_agent::ServerLimits,
) {
    use std::io::{BufReader, Write};

    // Accepted sockets inherit nonblocking from the listener on macOS/BSD;
    // timeouts only work on blocking sockets.
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    let _ = stream.set_nodelay(true);
    if stream.set_read_timeout(Some(limits.idle_timeout)).is_err()
        || stream.set_write_timeout(Some(limits.idle_timeout)).is_err()
    {
        return;
    }
    let mut writer = match stream.try_clone() {
        Ok(stream) => stream,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    let mut line_buf = Vec::with_capacity(4096);
    let mut encode_buf = Vec::with_capacity(4096);
    let session_nonce = match gpui_agent::hmac_auth::random_nonce() {
        Ok(nonce) => {
            if gpui_agent::write_json_line(
                &mut writer,
                &mut encode_buf,
                &gpui_agent::challenge_for_nonce(&nonce),
            )
            .is_err()
                || writer.flush().is_err()
            {
                return;
            }
            Some(nonce)
        }
        Err(_) => return,
    };
    let write_response = |writer: &mut std::net::TcpStream,
                          encode_buf: &mut Vec<u8>,
                          resp: &gpui_agent::Response| {
        if !resp.ok && resp.error_code.is_none() {
            let mut coded = resp.clone();
            coded.fill_error_code();
            let _ = gpui_agent::write_json_line(writer, encode_buf, &coded);
        } else {
            let _ = gpui_agent::write_json_line(writer, encode_buf, resp);
        }
    };
    let mut cache = gpui_agent::TreeCache::new();
    loop {
        if shutdown.load(Ordering::SeqCst) {
            return;
        }
        match gpui_agent::read_limited_line_into(&mut reader, &mut line_buf, limits.max_line_bytes)
        {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                write_response(
                    &mut writer,
                    &mut encode_buf,
                    &gpui_agent::Response::err("?", format!("bad request: {error}")),
                );
                return;
            }
            Err(_) => return,
        }
        if gpui_agent::line_is_blank(&line_buf) {
            continue;
        }
        let req: gpui_agent::Request = match serde_json::from_slice(&line_buf) {
            Ok(req) => req,
            Err(error) => {
                write_response(
                    &mut writer,
                    &mut encode_buf,
                    &gpui_agent::Response::err("?", format!("bad json: {error}")),
                );
                return;
            }
        };
        let nonce = session_nonce.as_ref().map(|nonce| nonce.as_slice());
        if let Err(resp) = gpui_agent::authorize_request(&req, Some(token), nonce) {
            write_response(&mut writer, &mut encode_buf, &resp);
            return;
        }
        let shutdown_op = matches!(req.op, Op::Shutdown);
        let confirmed_quit = gpui_agent::op_is_confirmed_quit(&req.op);
        let timeout_ms = match &req.op {
            Op::Wait {
                timeout_ms: Some(timeout_ms),
            } => Some(*timeout_ms),
            Op::WaitUntil { timeout_ms, .. } => Some(*timeout_ms),
            _ => None,
        };
        let resp = if let Some(timeout_ms) = timeout_ms {
            // Timed waits poll the way gpui-agent's own `serve_host` does: one
            // lock per check, released between polls, so another client can
            // change the UI this one waits on. Shutdown stops a wait too.
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
            loop {
                if shutdown.load(Ordering::SeqCst) {
                    return;
                }
                let step = {
                    let host = host.lock().expect("host");
                    worker_wait_step(&host, &mut cache, &req, Some(token), deadline)
                };
                if let Some(resp) = step {
                    break resp;
                }
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                std::thread::sleep(remaining.min(std::time::Duration::from_millis(10)));
            }
        } else {
            let mut host = host.lock().expect("host");
            if shutdown.load(Ordering::SeqCst) {
                return;
            }
            gpui_agent::handle_request_cached(&mut *host, &mut cache, req, Some(token), nonce)
        };
        write_response(&mut writer, &mut encode_buf, &resp);
        if shutdown_op || (confirmed_quit && resp.ok) {
            shutdown.store(true, Ordering::SeqCst);
            return;
        }
    }
}

/// One poll of a timed `Op::Wait`/`Op::WaitUntil`, matching gpui-agent
/// 0.3.0's `dispatch::wait_step` (which is `pub(crate)` there): `None` while
/// the wait can still be satisfied, `Some` once it resolves or times out.
/// Called with the host lock held for exactly one check.
#[cfg(feature = "dev-agent")]
fn worker_wait_step(
    host: &NshAgentHost,
    cache: &mut gpui_agent::TreeCache,
    req: &gpui_agent::Request,
    token: Option<&str>,
    deadline: std::time::Instant,
) -> Option<gpui_agent::Response> {
    match &req.op {
        Op::Wait {
            timeout_ms: Some(_),
        } => {
            let mut hello = host.hello();
            if hello.ready {
                hello.auth = gpui_agent::HelloAuth::from_token_configured(token);
                gpui_agent::discovery::fill_hello_identity(&mut hello);
                let mut response = gpui_agent::Response::ok(&req.id);
                response.hello = Some(hello);
                Some(response)
            } else if std::time::Instant::now() >= deadline {
                Some(gpui_agent::Response::err(&req.id, "wait timed out"))
            } else {
                None
            }
        }
        Op::WaitUntil { spec, .. } => {
            let tree = cache.snapshot(host);
            match gpui_agent::assert_tree(&tree, spec) {
                Ok(()) => Some(gpui_agent::Response::ok(&req.id)),
                Err(error) => {
                    if gpui_agent::is_in_viewport_unavailable(&error)
                        && tree.platform == PlatformKind::Headless
                    {
                        return Some(gpui_agent::Response::err(&req.id, error));
                    }
                    if std::time::Instant::now() >= deadline {
                        return Some(gpui_agent::Response::err(
                            &req.id,
                            format!("wait_until timed out: {error}"),
                        ));
                    }
                    None
                }
            }
        }
        _ => unreachable!("worker_wait_step requires a timed wait op"),
    }
}

/// Validates the upstream environment configuration without starting a worker.
#[cfg(feature = "dev-agent")]
pub fn worker_config_from_env() -> Result<Option<(SocketAddr, String)>, String> {
    if std::env::var("GPUI_AGENT").ok().as_deref() != Some("1") {
        return Ok(None);
    }
    let Some(config) = gpui_agent::from_env().map_err(|error| error.to_string())? else {
        return Err("GPUI_AGENT=1 requires GPUI_AGENT_TOKEN and GPUI_AGENT_ADDR".into());
    };
    let token = config
        .token
        .filter(|token| !token.is_empty())
        .ok_or("GPUI_AGENT=1 requires a nonempty GPUI_AGENT_TOKEN")?;
    validate_worker_config(config.addr, &token)?;
    Ok(Some((config.addr, token)))
}

/// Starts the opt-in development worker from the upstream environment config.
#[cfg(feature = "dev-agent")]
pub fn start_from_env(host: NshAgentHost) -> Result<Option<WorkerHandle>, String> {
    let Some((addr, token)) = worker_config_from_env()? else {
        return Ok(None);
    };
    spawn_worker(addr, token, host).map(Some)
}

#[cfg(test)]
mod tests {
    use nsh_agent_actions::{SemanticScene, StrictNative};
    use nsh_core::geometry::{Bounds, Size};
    use nsh_testing::agent::{Native, Scene};

    use super::*;

    type PressedPoints = Arc<std::sync::Mutex<Vec<Point<Points>>>>;
    type ScrollLog = Arc<std::sync::Mutex<Vec<(Point<Points>, Point<Points>)>>>;
    type HoldLog = Arc<std::sync::Mutex<Vec<(String, bool)>>>;
    type KeyLog = Arc<std::sync::Mutex<Vec<String>>>;
    type InputUnderCoverFixture = (NshAgentHost, ScrollLog);
    type SecondaryCapableFixture = (NshAgentHost, PressedPoints, HoldLog, KeyLog);

    struct SnapshotScene(
        Result<Vec<SemanticNode>, String>,
        u64,
        /// How many times the semantic tree was built.
        Arc<std::sync::atomic::AtomicUsize>,
    );

    impl Scene for SnapshotScene {
        fn activity(&self) -> Result<nsh_testing::agent::Activity, String> {
            Ok(nsh_testing::agent::Activity {
                batches: self.1,
                since_last: Some(std::time::Duration::ZERO),
                batches_before_app: 0,
            })
        }

        fn take_errors(&self) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }

        fn pick(
            &self,
            _: &str,
            _: nsh_dev::protocol::PickTarget,
        ) -> Result<nsh_testing::Pick, String> {
            Err("unused test scene method".into())
        }

        fn scroll_ancestors(&self, id: NodeId) -> Result<Vec<(NodeId, bool)>, String> {
            if id == 3 {
                Ok(vec![(42, false)])
            } else {
                Ok(Vec::new())
            }
        }

        fn long_press_delay(&self, _: NodeId) -> Result<Option<f32>, String> {
            Ok(None)
        }

        fn horizontal(&self, _: NodeId) -> Result<bool, String> {
            Ok(false)
        }

        fn texts(&self, _: Option<&str>) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }

        fn layout_nodes(&self) -> Result<Vec<nsh_dev::protocol::LayoutNode>, String> {
            Ok(Vec::new())
        }

        fn count(&self, _: &str) -> Result<usize, String> {
            Ok(0)
        }

        fn matches(&self, _: &str) -> Result<bool, String> {
            Ok(false)
        }

        fn enabled(&self, _: &str) -> Result<bool, String> {
            Ok(false)
        }

        fn span_style(&self, _: &str) -> Result<nsh_dev::protocol::SpanStyle, String> {
            Err("unused test scene method".into())
        }

        fn view_style(&self, _: &str) -> Result<Option<nsh_dev::protocol::ViewStyle>, String> {
            Err("unused test scene method".into())
        }

        fn input_id(&self, _: &str) -> Result<Option<NodeId>, String> {
            Ok(None)
        }

        fn layout(&self, _: &str) -> Result<Option<nsh_dev::protocol::ViewLayout>, String> {
            Ok(None)
        }

        fn accessibility(
            &self,
            _: Option<&str>,
        ) -> Result<Option<nsh_dev::protocol::AccessibilityNode>, String> {
            Ok(None)
        }

        fn dialogs(&self) -> Result<Vec<nsh_core::AlertDialogRequest>, String> {
            Ok(Vec::new())
        }

        fn pending_dialog(&self) -> Result<Option<nsh_core::AlertDialogRequest>, String> {
            Ok(None)
        }

        fn answered(&self) -> Result<(), String> {
            Ok(())
        }

        fn menu(&self) -> Result<Option<Vec<nsh_core::desktop::MenuItem>>, String> {
            Ok(None)
        }

        fn menu_closed(&self) -> Result<(), String> {
            Ok(())
        }

        fn clipboard(&self) -> Result<Option<String>, String> {
            Ok(None)
        }

        fn storage(&self) -> Result<std::collections::BTreeMap<String, String>, String> {
            Ok(std::collections::BTreeMap::new())
        }

        fn set_viewport(&self, _: Size<Points>) -> Result<(), String> {
            Ok(())
        }

        fn span(&self, _: NodeId) -> Result<Option<(NodeId, u32, u32)>, String> {
            Ok(None)
        }

        fn move_clock(&self, _: nsh_dev::protocol::ClockChange) -> Result<(), String> {
            Ok(())
        }

        fn send_host_event(&self, _: &str, _: serde_json::Value) -> Result<(), String> {
            Ok(())
        }

        fn opened_urls(&self) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }

        fn window_of(&self, id: NodeId) -> Result<NodeId, String> {
            Ok(if id == 7 { 70 } else { nsh_core::ROOT_ID })
        }

        fn window_root(&self, id: &str) -> Result<Option<NodeId>, String> {
            Ok(match id {
                "main" => Some(nsh_core::ROOT_ID),
                "print" => Some(70),
                _ => None,
            })
        }
    }

    impl SemanticScene for SnapshotScene {
        fn semantic_tree(&self) -> Result<Vec<SemanticNode>, String> {
            self.2.fetch_add(1, Ordering::Relaxed);
            self.0.clone()
        }
    }

    type DragRecords = Arc<std::sync::Mutex<Vec<(Point<Points>, Point<Points>)>>>;

    /// Available, the text of a masked input, not laid out.
    struct SnapshotNative {
        available: bool,
        input: Option<String>,
        viewport_unlaid: bool,
        hit: Option<NodeId>,
        presses: Arc<std::sync::Mutex<Vec<Point<Points>>>>,
        drags: DragRecords,
        keyboard: Result<Option<Bounds<Points>>, String>,
        /// The platform's text menu showing.
        text_menu: Option<nsh_agent_actions::TextMenu>,
        /// The text menu items the host was asked to press.
        menu_presses: Arc<std::sync::Mutex<Vec<String>>>,
        /// Whether the clipboard holds a clip the agent set.
        agent_clip: Option<bool>,
        /// The clipboard's generation, when the platform has one; a copy
        /// chord the agent presses moves it when `copies` is set.
        generation: Option<Arc<std::sync::atomic::AtomicU64>>,
        copies: bool,
        /// Whether the clipboard's text is the one asked, as the platform
        /// compares it.
        clip_text_is: Option<bool>,
        /// The view the platform says has the focus: a press inside the
        /// input moves it there when `press_focuses`, as a platform's does.
        focused: std::sync::Mutex<Option<NodeId>>,
        /// Whether a press inside the input gives it the focus; false
        /// models a platform whose focus stays where it was.
        press_focuses: bool,
        /// Whether the platform reports the focus at all; false models one
        /// whose `focused` never answers, where the focus proof proceeds on
        /// trust after the settle.
        reports_focus: bool,
        /// The keystrokes pressed.
        keys: Arc<std::sync::Mutex<Vec<String>>>,
        /// Input 3's selection, as the platform holds it.
        selection: Option<(u32, u32)>,
        /// How many times the selections were read.
        selection_reads: Arc<std::sync::atomic::AtomicUsize>,
        /// The hit after a scroll in the scroll-clear tests.
        hit_after_scroll: Option<NodeId>,
        /// Scrolls the test native recorded.
        scrolls: ScrollLog,
        /// Secondary presses and modifier hold transitions recorded.
        right_clicks: PressedPoints,
        holds: HoldLog,
        /// Whether this fake is a capable desktop backend.
        input_capabilities: bool,
        /// Window roots this fake was asked to capture.
        window_shots: Arc<std::sync::Mutex<Vec<NodeId>>>,
    }

    impl SnapshotNative {
        fn new(available: bool, input: Option<String>, viewport_unlaid: bool) -> Self {
            Self {
                available,
                input,
                viewport_unlaid,
                hit: Some(3),
                presses: Arc::default(),
                drags: Arc::default(),
                keyboard: Ok(None),
                text_menu: None,
                menu_presses: Arc::default(),
                agent_clip: None,
                generation: None,
                copies: true,
                clip_text_is: None,
                focused: std::sync::Mutex::new(None),
                press_focuses: true,
                reports_focus: true,
                keys: Arc::default(),
                selection: None,
                selection_reads: Arc::default(),
                hit_after_scroll: None,
                scrolls: Arc::default(),
                right_clicks: Arc::default(),
                holds: Arc::default(),
                input_capabilities: false,
                window_shots: Arc::default(),
            }
        }
    }

    impl StrictNative for SnapshotNative {
        fn focus_known(&self) -> bool {
            self.reports_focus
        }

        fn focus_node(&self, _: NodeId) -> Result<(), String> {
            Ok(())
        }

        fn available(&self) -> bool {
            self.available
        }

        fn keyboard_frame(&self) -> Result<Option<Bounds<Points>>, String> {
            self.keyboard.clone()
        }

        fn laid_out(&self) -> Result<(), String> {
            if self.viewport_unlaid {
                Err("the viewport is not laid out yet".into())
            } else {
                Ok(())
            }
        }

        fn supports_secondary_press(&self) -> bool {
            self.input_capabilities
        }

        fn supports_pointer_modifiers(&self) -> bool {
            self.input_capabilities
        }

        fn supports_key_modifiers(&self) -> bool {
            self.input_capabilities
        }

        fn hit_at(&self, at: Point<Points>) -> Result<Option<NodeId>, String> {
            if !self.scrolls.lock().unwrap().is_empty() && self.hit_after_scroll.is_some() {
                return Ok(self.hit_after_scroll);
            }
            if self.hit == Some(9)
                && let Some(cover) = self.bounds(9)
                && !cover.contains(&at)
            {
                return Ok(Some(42));
            }
            Ok(self.hit)
        }

        fn text_menu(&self) -> Option<nsh_agent_actions::TextMenu> {
            self.text_menu.clone()
        }

        fn press_text_menu_item(&self, word: &str) -> Result<(), String> {
            self.menu_presses.lock().unwrap().push(word.to_owned());
            if self.copies
                && matches!(word, "copy" | "cut")
                && let Some(generation) = &self.generation
            {
                generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            Ok(())
        }

        fn clipboard_set_by_agent(&self) -> Option<bool> {
            self.agent_clip
        }

        fn clipboard_generation(&self) -> Option<u64> {
            self.generation
                .as_ref()
                .map(|g| g.load(std::sync::atomic::Ordering::SeqCst))
        }

        fn clipboard_text_is(&self, _: &str) -> Option<bool> {
            self.clip_text_is
        }

        fn input_selections(&self, ids: &[NodeId]) -> HashMap<NodeId, (u32, u32)> {
            self.selection_reads
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            ids.iter()
                .filter(|&&id| id == 3)
                .filter_map(|&id| Some((id, self.selection?)))
                .collect()
        }
    }

    impl Native for SnapshotNative {
        fn press_keys(&self, keys: &str) -> Result<(), String> {
            self.keys.lock().unwrap().push(keys.to_owned());
            if self.copies
                && nsh_agent_actions::is_copy_chord(keys)
                && let Some(generation) = &self.generation
            {
                generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            Ok(())
        }

        fn bounds(&self, id: NodeId) -> Option<nsh_core::geometry::Bounds<Points>> {
            let (x, y, width, height) = match id {
                1 => (0.0, 0.0, 100.0, 100.0),
                2 => (80.0, 80.0, 30.0, 30.0),
                3 => (5.0, 5.0, 10.0, 10.0),
                9 => (5.0, 5.0, 10.0, 10.0),
                42 => (0.0, 0.0, 50.0, 50.0),
                5 => (0.0, 45.0, 50.0, 5.0),
                10 => (0.0, 45.0, 50.0, 0.0),
                11 => (0.0, 0.0, 50.0, 50.0),
                12 => (5.0, 20.0, 20.0, 20.0),
                _ => return None,
            };
            Some(Bounds::new(
                Point::new(Points(x), Points(y)),
                Size::new(Points(width), Points(height)),
            ))
        }

        fn viewport(&self) -> Size<Points> {
            Size::new(Points(50.0), Points(50.0))
        }

        fn press(&self, at: Point<Points>) {
            self.presses.lock().unwrap().push(at);
            if self.press_focuses
                && let Some(input) = self.bounds(3)
                && input.contains(&at)
            {
                *self.focused.lock().unwrap() = Some(3);
            }
        }

        fn right_click(&self, at: Point<Points>) -> Result<(), String> {
            self.right_clicks.lock().unwrap().push(at);
            Ok(())
        }

        fn hold_keys(&self, keys: &str, down: bool) -> Result<(), String> {
            self.holds.lock().unwrap().push((keys.to_owned(), down));
            Ok(())
        }

        fn long_press(&self, _: Point<Points>, _: std::time::Duration) {}
        fn scroll(&self, at: Point<Points>, delta: Point<Points>) {
            self.scrolls.lock().unwrap().push((at, delta));
        }

        fn drag(
            &self,
            from: Point<Points>,
            to: Point<Points>,
            _: nsh_testing::DragOptions,
        ) -> Result<(), String> {
            self.drags.lock().unwrap().push((from, to));
            Ok(())
        }

        fn type_text(&self, _: &str) {}
        fn key(&self, _: nsh_testing::agent::Key) {}
        fn focused(&self) -> Option<NodeId> {
            if self.reports_focus {
                *self.focused.lock().unwrap()
            } else {
                None
            }
        }
        fn input_text(&self, id: NodeId) -> Option<String> {
            (id == 3).then(|| self.input.clone()).flatten()
        }
        fn back(&self) -> Result<(), String> {
            Ok(())
        }
        fn answer_dialog(&self, _: Option<&str>) -> Result<(), String> {
            Ok(())
        }
        fn animating(&self) -> bool {
            false
        }
        fn screenshot(&self) -> Result<Vec<u8>, String> {
            Err("not available".into())
        }

        fn window_screenshot(&self, window: NodeId) -> Result<Vec<u8>, String> {
            self.window_shots.lock().unwrap().push(window);
            Ok(gpui_agent::screenshot::TEST_PNG.to_vec())
        }
        fn resize(&self, _: Points, _: Points) -> Result<(), String> {
            Ok(())
        }
        fn set_dark(&self, _: bool) -> Result<(), String> {
            Ok(())
        }
        fn quit(&self) {}
    }

    fn snapshot_host_with_availability(scene: SnapshotScene, available: bool) -> NshAgentHost {
        snapshot_host_with_native(scene, SnapshotNative::new(available, None, false))
    }

    fn snapshot_host_with_native(scene: SnapshotScene, native: SnapshotNative) -> NshAgentHost {
        let agent = Arc::new(Agent::requiring_native_hit_test(
            Arc::new(scene),
            Box::new(native),
        ));
        NshAgentHost::new("test", PlatformKind::Desktop, agent).unwrap()
    }

    fn snapshot_host(scene: SnapshotScene) -> NshAgentHost {
        snapshot_host_with_availability(scene, true)
    }

    fn snapshot_host_on(platform: PlatformKind) -> NshAgentHost {
        let agent = Arc::new(Agent::requiring_native_hit_test(
            Arc::new(SnapshotScene(Ok(sample_nodes()), 1, Default::default())),
            Box::new(SnapshotNative::new(true, None, false)),
        ));
        NshAgentHost::new("test", platform, agent).unwrap()
    }

    fn find_ui<'a>(nodes: &'a [UiNode], id: &str) -> Option<&'a UiNode> {
        nodes.iter().find_map(|node| {
            if node.id == id {
                Some(node)
            } else {
                find_ui(&node.children, id)
            }
        })
    }

    fn sample_nodes() -> Vec<SemanticNode> {
        let mut root = SemanticNode::default();
        root.id = 1;
        root.role = "group".into();
        root.clipping = true;
        let mut child = SemanticNode::default();
        child.id = 2;
        child.parent = Some(1);
        child.test_id = Some("offscreen".into());
        child.hint = Some("reveal me".into());
        child.grouped = true;
        let mut visible = SemanticNode::default();
        visible.id = 3;
        visible.parent = Some(1);
        visible.test_id = Some("visible".into());
        visible.hint = Some("search gallery".into());
        visible.grouped = true;
        vec![root, child, visible]
    }

    #[test]
    fn a_viewport_screenshot_target_captures_that_nodes_window() {
        let mut nodes = sample_nodes();
        let mut print = SemanticNode::default();
        print.id = 7;
        print.parent = Some(70);
        print.test_id = Some("print-sheet".into());
        nodes.push(print);
        let scene = SnapshotScene(Ok(nodes), 1, Default::default());
        let native = SnapshotNative::new(true, None, false);
        let shots = native.window_shots.clone();
        let directory =
            std::env::temp_dir().join(format!("nsh-gpui-agent-window-shot-{}", std::process::id()));
        let host = snapshot_host_with_native(scene, native).with_screenshot_directory(&directory);
        let path = Some("shot.png".into());
        let target = Some("print-sheet".into());
        let spec = ScreenshotSpec::from_op(&path, ScreenshotMode::Viewport, &target, None);

        host.screenshot(spec).unwrap();

        assert_eq!(*shots.lock().unwrap(), vec![70]);
        assert!(find_ui(&host.snapshot().nodes, "print-sheet").is_some());
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn a_viewport_screenshot_target_can_name_the_window() {
        let scene = SnapshotScene(Ok(sample_nodes()), 1, Default::default());
        let native = SnapshotNative::new(true, None, false);
        let shots = native.window_shots.clone();
        let directory = std::env::temp_dir().join(format!(
            "nsh-gpui-agent-named-window-shot-{}",
            std::process::id()
        ));
        let host = snapshot_host_with_native(scene, native).with_screenshot_directory(&directory);
        let path = Some("shot.png".into());
        let target = Some("print".into());
        let spec = ScreenshotSpec::from_op(&path, ScreenshotMode::Viewport, &target, None);

        host.screenshot(spec).unwrap();

        assert_eq!(*shots.lock().unwrap(), vec![70]);
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn worker_config_requires_loopback_and_nonempty_token() {
        assert!(validate_worker_config("127.0.0.1:17421".parse().unwrap(), "secret").is_ok());
        assert!(validate_worker_config("127.0.0.1:17421".parse().unwrap(), "  ").is_err());
        assert!(validate_worker_config("0.0.0.0:17421".parse().unwrap(), "secret").is_err());
    }

    #[test]
    fn snapshot_preserves_offscreen_metadata_and_clipped_visibility() {
        let host = snapshot_host(SnapshotScene(Ok(sample_nodes()), 1, Default::default()));
        let snapshot = host.snapshot();
        assert!(snapshot.ready);
        assert!(snapshot.nodes[0].visible);
        let child = &snapshot.nodes[0].children[0];
        assert_eq!(child.id, "offscreen");
        assert!(!child.visible);
        assert!(child.states.iter().any(|state| state == "hint: reveal me"));
        assert!(child.states.iter().any(|state| state == "grouped"));
        let compact = gpui_agent::compact_lines(&snapshot);
        assert!(compact.contains("hint: search gallery"));
        assert!(compact.contains("[grouped]"));
    }

    #[test]
    fn snapshot_modal_content_reports_painted_frame_across_zero_height_host() {
        let mut host = SemanticNode::default();
        host.id = 10;
        host.parent = Some(1);
        host.test_id = Some("sheet-host".into());
        host.clipping = true;
        let mut modal = SemanticNode::default();
        modal.id = 11;
        modal.parent = Some(10);
        modal.role = "dialog".into();
        modal.modal = true;
        let mut done = SemanticNode::default();
        done.id = 12;
        done.parent = Some(11);
        done.test_id = Some("sheet-done".into());
        done.role = "button".into();
        let mut nodes = sample_nodes();
        nodes.extend([host, modal, done]);

        let host = snapshot_host(SnapshotScene(Ok(nodes), 1, Default::default()));
        let snapshot = host.snapshot();
        let done = find_ui(&snapshot.nodes, "sheet-done").unwrap();
        assert!(done.visible);
        assert_eq!(done.bounds.x, 5.0);
        assert_eq!(done.bounds.y, 20.0);
        assert_eq!(done.bounds.w, 20.0);
        assert_eq!(done.bounds.h, 20.0);
    }

    #[test]
    fn snapshot_builds_the_semantic_tree_once() {
        let builds = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut nodes = sample_nodes();
        // An unrealized row with layout bounds makes its geometry lookup
        // walk to the realized root. That walk must reuse this same tree:
        // rebuilding it once per row makes a snapshot quadratic.
        nodes[0].frame = Some(Bounds::new(
            Point::new(Points(0.0), Points(0.0)),
            Size::new(Points(100.0), Points(100.0)),
        ));
        nodes[1].frame = Some(Bounds::new(
            Point::new(Points(80.0), Points(80.0)),
            Size::new(Points(30.0), Points(30.0)),
        ));
        let host = snapshot_host(SnapshotScene(Ok(nodes), 1, builds.clone()));
        let snapshot = host.snapshot();
        assert!(snapshot.ready);
        assert_eq!(snapshot.nodes[0].children.len(), 2);
        assert_eq!(builds.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn snapshot_never_shows_a_masked_input_text() {
        let secret = "hunter2";
        for masked in [true, false] {
            let mut nodes = sample_nodes();
            nodes[2].role = "textbox".into();
            nodes[2].input = true;
            if masked {
                nodes[2].states.push("masked".into());
                nodes[2].value = Some("\u{2022}".repeat(secret.len()));
            }
            let mut host = snapshot_host_with_native(
                SnapshotScene(Ok(nodes), 1, Default::default()),
                SnapshotNative::new(true, Some(secret.into()), false),
            );
            let snapshot = host.snapshot();
            let input = &snapshot.nodes[0].children[1];
            let lines = gpui_agent::compact_lines(&snapshot);
            if masked {
                assert_eq!(input.value.as_deref(), Some("•••••••"));
                assert!(input.states.iter().any(|state| state == "masked"));
                assert!(!lines.contains(secret), "{lines}");
                for op in [
                    Op::type_text("visible", secret),
                    Op::SetValue {
                        target: "visible".into(),
                        value: secret.into(),
                        expect_fingerprint: None,
                    },
                ] {
                    let reply = format!("{:?}", host.dispatch(&op));
                    assert!(!reply.contains(secret), "{reply}");
                }
            } else {
                assert_eq!(input.value.as_deref(), Some(secret));
            }
        }
    }

    #[test]
    fn snapshot_ends_with_the_platforms_text_menu_while_it_shows() {
        for menu in [
            None,
            nsh_agent_actions::TextMenu::from_strings(&[
                "insertion".into(),
                "3".into(),
                "paste".into(),
                "select-all".into(),
            ]),
        ] {
            let mut native = SnapshotNative::new(true, None, false);
            native.text_menu = menu.clone();
            let host = snapshot_host_with_native(
                SnapshotScene(Ok(sample_nodes()), 1, Default::default()),
                native,
            );
            let snapshot = host.snapshot();
            let found = snapshot.nodes.iter().find(|node| node.id == TEXT_MENU_ID);
            let Some(menu) = menu else {
                assert!(found.is_none());
                continue;
            };
            let node = found.expect("the text menu's node");
            assert_eq!(node.role, "menu");
            assert!(!node.enabled);
            assert!(node.states.iter().any(|state| state == "system"));
            assert!(node.states.iter().any(|state| state == menu.kind));
            // Node 3 is `visible` in the sample.
            assert!(
                node.states.iter().any(|state| state == "field: visible"),
                "{:?}",
                node.states
            );
            let items: Vec<(&str, &str, bool)> = node
                .children
                .iter()
                .map(|item| (item.id.as_str(), item.name.as_str(), item.enabled))
                .collect();
            assert_eq!(
                items,
                [
                    ("system-text-menu-paste", "paste", true),
                    ("system-text-menu-select-all", "select-all", true),
                ]
            );
        }
    }

    #[test]
    fn text_menu_items_are_named_by_their_word_and_only_in_app_ones_take_presses() {
        let words = ["copy", "share", "other", "other"].map(String::from);
        assert_eq!(
            text_menu_item_ids(&words),
            [
                "system-text-menu-copy",
                "system-text-menu-share",
                "system-text-menu-other",
                "system-text-menu-other-2",
            ]
        );
        assert_eq!(text_menu_item_word("system-text-menu-copy"), Some("copy"));
        assert_eq!(text_menu_item_word("system-text-menu"), None);
        assert_eq!(text_menu_item_word("system-text-menu-"), None);
        assert_eq!(text_menu_item_word("visible"), None);
    }

    #[test]
    fn a_press_on_a_text_menu_item_goes_through_the_menu() {
        let menu = nsh_agent_actions::TextMenu::from_strings(
            &["selection", "3", "cut", "copy", "share"].map(String::from),
        );
        let mut native = SnapshotNative::new(true, None, false);
        native.text_menu = menu;
        let pressed = native.menu_presses.clone();
        let mut host = snapshot_host_with_native(
            SnapshotScene(Ok(sample_nodes()), 1, Default::default()),
            native,
        );

        host.dispatch(&Op::click("system-text-menu-copy")).unwrap();
        assert_eq!(*pressed.lock().unwrap(), ["copy"]);

        // An item that leaves the app, one the menu lacks, a word that is
        // no item: refused, and nothing reaches the platform.
        for target in [
            "system-text-menu-share",
            "system-text-menu-paste",
            "system-text-menu-other-2",
        ] {
            let error = host
                .dispatch(&Op::Press {
                    target: Some(target.into()),
                    x: None,
                    y: None,
                    within: None,
                    expect_fingerprint: None,
                    button: gpui_agent::PressButton::Primary,
                    modifiers: Vec::new(),
                })
                .unwrap_err();
            assert!(!error.is_empty(), "{target}");
        }
        assert_eq!(*pressed.lock().unwrap(), ["copy"]);
    }

    #[test]
    fn paste_through_the_menu_needs_a_clip_this_run_set() {
        // A foreign clip, one the platform cannot vouch for, and this run's.
        for (agent_clip, pastes) in [(Some(false), false), (None, false), (Some(true), true)] {
            let mut native = SnapshotNative::new(true, None, false);
            native.text_menu = nsh_agent_actions::TextMenu::from_strings(
                &["insertion", "3", "paste", "select-all"].map(String::from),
            );
            native.agent_clip = agent_clip;
            let pressed = native.menu_presses.clone();
            let mut host = snapshot_host_with_native(
                SnapshotScene(Ok(sample_nodes()), 1, Default::default()),
                native,
            );
            let result = host.dispatch(&Op::click("system-text-menu-paste"));
            if pastes {
                result.unwrap();
                assert_eq!(*pressed.lock().unwrap(), ["paste"]);
            } else {
                let error = result.unwrap_err();
                assert!(
                    error.contains("clipboard was not set by this run"),
                    "{agent_clip:?}: {error}"
                );
                assert!(pressed.lock().unwrap().is_empty(), "{agent_clip:?}");
            }
        }
    }

    #[test]
    fn copy_through_the_menu_does_not_ask_whose_clip_it_is() {
        // Copy and select-all write no foreign text into a field.
        let mut native = SnapshotNative::new(true, None, false);
        native.text_menu = nsh_agent_actions::TextMenu::from_strings(
            &["selection", "3", "copy", "select-all"].map(String::from),
        );
        native.agent_clip = Some(false);
        let pressed = native.menu_presses.clone();
        let mut host = snapshot_host_with_native(
            SnapshotScene(Ok(sample_nodes()), 1, Default::default()),
            native,
        );
        host.dispatch(&Op::click("system-text-menu-copy")).unwrap();
        host.dispatch(&Op::click("system-text-menu-select-all"))
            .unwrap();
        assert_eq!(*pressed.lock().unwrap(), ["copy", "select-all"]);
    }

    #[test]
    fn copy_through_the_menu_claims_clipboard_ownership_via_generation() {
        let (mut host, _, generation) = generation_host_with(true, |node, native| {
            node.value = Some("hello".into());
            native.selection = Some((0, 5));
            native.clip_text_is = Some(true);
            native.text_menu = nsh_agent_actions::TextMenu::from_strings(
                &["selection", "3", "cut", "copy", "paste"].map(String::from),
            );
        });
        assert!(
            host.dispatch(&Op::click("system-text-menu-paste"))
                .unwrap_err()
                .contains("clipboard was not set by this run")
        );
        host.dispatch(&Op::click("system-text-menu-copy")).unwrap();
        host.dispatch(&Op::click("system-text-menu-paste")).unwrap();
        // Another write invalidates ownership for subsequent pastes.
        generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        assert!(
            host.dispatch(&Op::click("system-text-menu-paste"))
                .unwrap_err()
                .contains("clipboard was not set by this run")
        );
    }

    #[test]
    fn edit_menu_copy_without_selected_input_text_stays_anothers() {
        // Selectable non-input text opens `TextMenu::EDIT` with `field: None`.
        // The agent does not know what that copy wrote, so a generation advance
        // alone is not proof against a foreign write in the settling window.
        let (mut host, _, _) = generation_host_with(true, |node, native| {
            node.value = Some("unrelated".into());
            *native.focused.lock().unwrap() = Some(3);
            native.selection = Some((2, 2));
            native.clip_text_is = Some(true);
            native.text_menu = nsh_agent_actions::TextMenu::from_strings(
                &["edit", "", "copy", "paste", "select-all"].map(String::from),
            );
        });
        host.dispatch(&Op::click("system-text-menu-copy")).unwrap();
        let reply = format!("{:?}", host.dispatch(&Op::click("system-text-menu-paste")));
        assert!(
            reply.contains("clipboard was not set by this run"),
            "{reply}"
        );
    }

    #[test]
    fn a_paste_chord_needs_a_clip_this_run_set() {
        // A foreign clip and one the platform cannot vouch for: refused,
        // whichever spelling; this run's own clip: not refused for that.
        for (agent_clip, refused) in [(Some(false), true), (None, true), (Some(true), false)] {
            for chord in ["mod+v", "⌘+v", "ctl+v", "⇧+insert"] {
                let mut native = SnapshotNative::new(true, None, false);
                native.agent_clip = agent_clip;
                let mut host = snapshot_host_with_native(
                    SnapshotScene(Ok(sample_nodes()), 1, Default::default()),
                    native,
                );
                let reply = format!("{:?}", host.dispatch(&Op::key("visible", chord)));
                assert_eq!(
                    reply.contains("pastes the system clipboard"),
                    refused,
                    "{agent_clip:?} {chord}: {reply}"
                );
            }
        }
    }

    /// A host whose field `visible` (node 3) takes keys, with a clipboard
    /// generation that starts at 5: its pressed keys, and the generation.
    fn generation_host(
        copies: bool,
    ) -> (
        NshAgentHost,
        Arc<std::sync::Mutex<Vec<String>>>,
        Arc<std::sync::atomic::AtomicU64>,
    ) {
        generation_host_with(copies, |_, _| {})
    }

    /// [`generation_host`], with node 3 and the platform changed by `edit`
    /// first.
    fn generation_host_with(
        copies: bool,
        edit: impl FnOnce(&mut SemanticNode, &mut SnapshotNative),
    ) -> (
        NshAgentHost,
        Arc<std::sync::Mutex<Vec<String>>>,
        Arc<std::sync::atomic::AtomicU64>,
    ) {
        let mut nodes = sample_nodes();
        nodes[2].role = "textbox".into();
        nodes[2].input = true;
        nodes[2].enabled = true;
        let generation = Arc::new(std::sync::atomic::AtomicU64::new(5));
        let mut native = SnapshotNative::new(true, None, false);
        native.generation = Some(generation.clone());
        native.copies = copies;
        nodes[2].value = Some("hello".into());
        native.input = Some("hello".into());
        native.selection = Some((0, 5));
        native.clip_text_is = Some(true);
        edit(&mut nodes[2], &mut native);
        let keys = native.keys.clone();
        let host =
            snapshot_host_with_native(SnapshotScene(Ok(nodes), 1, Default::default()), native);
        (host, keys, generation)
    }

    #[test]
    fn a_paste_chord_after_this_runs_copy_pastes() {
        let (mut host, keys, _) = generation_host(true);
        host.dispatch(&Op::key("visible", "mod+c")).unwrap();
        host.dispatch(&Op::key("visible", "mod+v")).unwrap();
        assert_eq!(*keys.lock().unwrap(), ["mod+c", "mod+v"]);
    }

    #[test]
    fn a_paste_chord_without_this_runs_copy_is_refused() {
        // A clip already on the clipboard (generation 5) is another's.
        let (mut host, keys, _) = generation_host(true);
        let reply = format!("{:?}", host.dispatch(&Op::key("visible", "mod+v")));
        assert!(reply.contains("pastes the system clipboard"), "{reply}");
        assert!(keys.lock().unwrap().is_empty());
    }

    #[test]
    fn a_write_after_this_runs_copy_makes_the_clip_anothers() {
        let (mut host, keys, generation) = generation_host(true);
        host.dispatch(&Op::key("visible", "mod+c")).unwrap();
        // A person or another app copies something meanwhile.
        generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let reply = format!("{:?}", host.dispatch(&Op::key("visible", "ctrl+v")));
        assert!(reply.contains("pastes the system clipboard"), "{reply}");
        assert_eq!(*keys.lock().unwrap(), ["mod+c"]);
    }

    #[test]
    fn a_copy_that_wrote_nothing_leaves_the_clip_anothers() {
        // Nothing selected: the copy moves no generation.
        let (mut host, keys, _) = generation_host(false);
        host.dispatch(&Op::key("visible", "mod+c")).unwrap();
        let reply = format!("{:?}", host.dispatch(&Op::key("visible", "mod+v")));
        assert!(reply.contains("pastes the system clipboard"), "{reply}");
        assert_eq!(*keys.lock().unwrap(), ["mod+c"]);
    }

    #[test]
    fn a_copy_or_cut_chord_on_a_masked_field_is_refused() {
        for chord in ["mod+c", "ctrl+x", "shift+delete"] {
            let (mut host, keys, generation) = generation_host_with(true, |node, _| {
                node.states.push("masked".into());
            });
            let reply = format!("{:?}", host.dispatch(&Op::key("visible", chord)));
            assert!(
                reply.contains("the field is masked") && reply.contains("would give its text away"),
                "{chord}: {reply}"
            );
            assert!(keys.lock().unwrap().is_empty(), "{chord}");
            assert_eq!(generation.load(std::sync::atomic::Ordering::SeqCst), 5);
        }
        // Other keys still reach a masked field.
        let (mut host, keys, _) = generation_host_with(true, |node, _| {
            node.states.push("masked".into());
        });
        host.dispatch(&Op::key("visible", "Tab")).unwrap();
        assert_eq!(*keys.lock().unwrap(), ["Tab"]);
    }

    #[test]
    fn a_copy_chord_is_refused_while_a_masked_field_keeps_the_focus() {
        // The target (node 3) is no masked field, but focusing it leaves the
        // focus on the masked node 2, where the keys would go.
        let mut nodes = sample_nodes();
        nodes[1].input = true;
        nodes[1].states.push("masked".into());
        nodes[2].role = "textbox".into();
        nodes[2].input = true;
        nodes[2].enabled = true;
        let mut native = SnapshotNative::new(true, Some(String::new()), false);
        native.generation = Some(Arc::new(std::sync::atomic::AtomicU64::new(5)));
        native.press_focuses = false;
        *native.focused.lock().unwrap() = Some(2);
        let keys = native.keys.clone();
        let mut host =
            snapshot_host_with_native(SnapshotScene(Ok(nodes), 1, Default::default()), native);
        for chord in ["mod+c", "ctrl+x"] {
            let reply = format!("{:?}", host.dispatch(&Op::key("visible", chord)));
            assert!(reply.contains("the field is masked"), "{chord}: {reply}");
        }
        assert!(keys.lock().unwrap().is_empty());
        // Other keys still go.
        host.dispatch(&Op::key("visible", "Tab")).unwrap();
        assert_eq!(*keys.lock().unwrap(), ["Tab"]);
    }

    #[test]
    fn the_text_menus_cut_and_copy_are_refused_over_a_masked_field() {
        for (field, focused) in [("3", None), ("", Some(3))] {
            let mut nodes = sample_nodes();
            nodes[2].input = true;
            nodes[2].states.push("masked".into());
            let mut native = SnapshotNative::new(true, None, false);
            // An empty field slot: a menu that does not say its field, so
            // the focused one counts.
            native.text_menu = nsh_agent_actions::TextMenu::from_strings(
                &["selection", field, "cut", "copy", "select-all"].map(String::from),
            );
            *native.focused.lock().unwrap() = focused;
            let pressed = native.menu_presses.clone();
            let mut host =
                snapshot_host_with_native(SnapshotScene(Ok(nodes), 1, Default::default()), native);
            for word in ["cut", "copy"] {
                let reply = format!(
                    "{:?}",
                    host.dispatch(&Op::click(format!("system-text-menu-{word}")))
                );
                assert!(
                    reply.contains("the field is masked"),
                    "{field} {word}: {reply}"
                );
            }
            host.dispatch(&Op::click("system-text-menu-select-all"))
                .unwrap();
            assert_eq!(*pressed.lock().unwrap(), ["select-all"], "{field}");
        }
    }

    /// A field holding "123456789" with its whole text selected, whose
    /// platform compares the clip as `clip_text_is` says.
    fn selected_code_host(
        selection: (u32, u32),
        clip_text_is: Option<bool>,
    ) -> (NshAgentHost, Arc<std::sync::Mutex<Vec<String>>>) {
        let (host, keys, _) = generation_host_with(true, |node, native| {
            node.value = Some("123456789".into());
            native.input = Some("123456789".into());
            native.selection = Some(selection);
            native.clip_text_is = clip_text_is;
        });
        (host, keys)
    }

    #[test]
    fn a_copy_is_this_runs_when_the_clip_is_the_selected_text() {
        let (mut host, keys) = selected_code_host((0, 9), Some(true));
        host.dispatch(&Op::key("visible", "mod+c")).unwrap();
        host.dispatch(&Op::key("visible", "mod+v")).unwrap();
        assert_eq!(*keys.lock().unwrap(), ["mod+c", "mod+v"]);
    }

    #[test]
    fn a_copy_whose_clip_cannot_be_compared_stays_anothers() {
        // The generation moved and the selection is known, but the platform
        // cannot prove that the clipboard holds that selection: fail closed.
        let (mut host, keys) = selected_code_host((0, 9), None);
        host.dispatch(&Op::key("visible", "mod+c")).unwrap();
        let reply = format!("{:?}", host.dispatch(&Op::key("visible", "mod+v")));
        assert!(reply.contains("pastes the system clipboard"), "{reply}");
        assert_eq!(*keys.lock().unwrap(), ["mod+c"]);
    }

    #[test]
    fn a_copy_whose_clip_is_another_text_stays_anothers() {
        // The generation moved, but to a text the field did not have
        // selected: someone else wrote between the chord and the read.
        let (mut host, keys) = selected_code_host((0, 9), Some(false));
        host.dispatch(&Op::key("visible", "mod+c")).unwrap();
        let reply = format!("{:?}", host.dispatch(&Op::key("visible", "mod+v")));
        assert!(reply.contains("pastes the system clipboard"), "{reply}");
        assert_eq!(*keys.lock().unwrap(), ["mod+c"]);
    }

    #[test]
    fn a_copy_with_nothing_selected_never_makes_the_clip_this_runs() {
        // A bare caret copies nothing: a generation that moved anyway is
        // another's write.
        let (mut host, keys) = selected_code_host((4, 4), Some(true));
        host.dispatch(&Op::key("visible", "mod+c")).unwrap();
        let reply = format!("{:?}", host.dispatch(&Op::key("visible", "mod+v")));
        assert!(reply.contains("pastes the system clipboard"), "{reply}");
        assert_eq!(*keys.lock().unwrap(), ["mod+c"]);
    }

    #[test]
    fn empty_live_input_text_does_not_fall_back_to_stale_node_value() {
        // Live native text was cleared to `Some("")`, while `node.value` still
        // carries a stale semantic value. The empty live text is authoritative,
        // so copying must not claim clipboard ownership against stale text.
        let (mut host, keys, _) = generation_host_with(true, |node, native| {
            node.value = Some("stale value".into());
            native.input = Some(String::new());
            native.selection = Some((0, 5));
            native.clip_text_is = Some(true);
        });
        host.dispatch(&Op::key("visible", "mod+c")).unwrap();
        let reply = format!("{:?}", host.dispatch(&Op::key("visible", "mod+v")));
        assert!(reply.contains("pastes the system clipboard"), "{reply}");
        assert_eq!(*keys.lock().unwrap(), ["mod+c"]);
    }

    #[test]
    fn unavailable_live_input_text_does_not_fall_back_to_stale_node_value() {
        // `None` means the platform could not answer. The stale semantic value
        // is not proof of what the copy wrote.
        let (mut host, keys, _) = generation_host_with(true, |node, native| {
            node.value = Some("stale value".into());
            native.input = None;
            native.selection = Some((0, 5));
            native.clip_text_is = Some(true);
        });
        host.dispatch(&Op::key("visible", "mod+c")).unwrap();
        let reply = format!("{:?}", host.dispatch(&Op::key("visible", "mod+v")));
        assert!(reply.contains("pastes the system clipboard"), "{reply}");
        assert_eq!(*keys.lock().unwrap(), ["mod+c"]);
    }

    #[test]
    fn a_press_on_a_text_menu_item_is_refused_while_no_menu_shows() {
        let native = SnapshotNative::new(true, None, false);
        let pressed = native.menu_presses.clone();
        let mut host = snapshot_host_with_native(
            SnapshotScene(Ok(sample_nodes()), 1, Default::default()),
            native,
        );
        let error = host
            .dispatch(&Op::click("system-text-menu-copy"))
            .unwrap_err();
        assert!(error.contains("no text menu"), "{error}");
        assert!(pressed.lock().unwrap().is_empty());
    }

    #[test]
    fn snapshot_names_an_inputs_selection_as_the_platform_holds_it() {
        for (selection, state) in [
            (Some((0, 7)), Some("selection: 0-7")),
            (Some((3, 3)), Some("selection: 3-3")),
            (None, None),
        ] {
            let mut nodes = sample_nodes();
            nodes[2].role = "textbox".into();
            nodes[2].input = true;
            let mut native = SnapshotNative::new(true, Some("1234567".into()), false);
            native.selection = selection;
            let host =
                snapshot_host_with_native(SnapshotScene(Ok(nodes), 1, Default::default()), native);
            let snapshot = host.snapshot();
            let input = &snapshot.nodes[0].children[1];
            let found: Vec<&str> = input
                .states
                .iter()
                .map(String::as_str)
                .filter(|state| state.starts_with("selection: "))
                .collect();
            assert_eq!(
                found,
                state.into_iter().collect::<Vec<_>>(),
                "{selection:?}"
            );
        }
    }

    #[test]
    fn snapshot_reads_every_inputs_selection_in_one_call() {
        // Two inputs: one read of the platform for both, not one each.
        let mut nodes = sample_nodes();
        for node in &mut nodes[1..] {
            node.role = "textbox".into();
            node.input = true;
        }
        let mut native = SnapshotNative::new(true, Some("12".into()), false);
        native.selection = Some((0, 2));
        let reads = native.selection_reads.clone();
        let host =
            snapshot_host_with_native(SnapshotScene(Ok(nodes), 1, Default::default()), native);
        let snapshot = host.snapshot();
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(
            snapshot.nodes[0].children[1]
                .states
                .iter()
                .any(|state| state == "selection: 0-2")
        );
    }

    #[test]
    fn snapshot_gives_no_selection_to_a_node_that_is_not_an_input() {
        let nodes = sample_nodes();
        assert!(!nodes[2].input);
        let mut native = SnapshotNative::new(true, None, false);
        native.selection = Some((0, 2));
        let host =
            snapshot_host_with_native(SnapshotScene(Ok(nodes), 1, Default::default()), native);
        let snapshot = host.snapshot();
        let node = &snapshot.nodes[0].children[1];
        assert!(
            !node
                .states
                .iter()
                .any(|state| state.starts_with("selection: ")),
            "{:?}",
            node.states
        );
    }

    #[test]
    fn scene_failure_is_not_a_healthy_empty_snapshot() {
        let host = snapshot_host(SnapshotScene(
            Err("model unavailable".into()),
            1,
            Default::default(),
        ));
        let snapshot = host.snapshot();
        assert!(!snapshot.ready);
        assert!(snapshot.nodes.is_empty());
    }

    #[test]
    fn snapshot_is_not_ready_before_the_first_batch() {
        let host = snapshot_host(SnapshotScene(Ok(sample_nodes()), 0, Default::default()));
        let snapshot = host.snapshot();
        assert!(!snapshot.ready);
        assert!(snapshot.nodes.is_empty());
    }

    #[test]
    fn snapshot_is_not_ready_while_the_viewport_is_not_laid_out() {
        let host = snapshot_host_with_native(
            SnapshotScene(Ok(sample_nodes()), 1, Default::default()),
            SnapshotNative::new(true, None, true),
        );
        let snapshot = host.snapshot();
        assert!(!snapshot.ready);
        assert!(snapshot.nodes.is_empty());
    }

    #[test]
    fn hello_is_not_ready_while_the_viewport_is_not_laid_out() {
        let host = snapshot_host_with_native(
            SnapshotScene(Ok(sample_nodes()), 1, Default::default()),
            SnapshotNative::new(true, None, true),
        );
        assert!(!host.hello().ready);
    }

    #[test]
    fn detached_surface_reports_unavailable() {
        let mut host = snapshot_host_with_availability(
            SnapshotScene(Ok(sample_nodes()), 1, Default::default()),
            false,
        );
        assert!(!host.hello().ready);
        assert!(!host.snapshot().ready);
        let error = host
            .dispatch(&Op::Invoke {
                name: "press".into(),
                args: serde_json::json!({"target":"visible"}),
            })
            .unwrap_err();
        assert!(error.contains("unavailable"));
    }

    #[test]
    fn hello_lists_the_gated_operations_the_platform_delivers() {
        let host = snapshot_host_with_native(
            SnapshotScene(Ok(sample_nodes()), 1, Default::default()),
            SnapshotNative::new(true, None, false),
        );
        let hello = host.hello();
        assert_eq!(hello.framework.as_deref(), Some("nsh"));
        for feature in ["press", "scroll", "drag"] {
            assert!(hello.features.iter().any(|name| name == feature));
        }
        let lists = |name: &str| hello.features.iter().any(|feature| feature == name);
        match hello.platform {
            PlatformKind::Mobile => assert!(lists("swipe") && !lists("hover")),
            _ => assert!(lists("hover") && !lists("swipe")),
        }
    }

    fn keyboard_host(keyboard: Result<Option<Bounds<Points>>, String>) -> NshAgentHost {
        let mut native = SnapshotNative::new(true, None, false);
        native.keyboard = keyboard;
        let agent = Arc::new(Agent::requiring_native_hit_test(
            Arc::new(SnapshotScene(Ok(sample_nodes()), 1, Default::default())),
            Box::new(native),
        ));
        NshAgentHost::new("test", PlatformKind::Mobile, agent).unwrap()
    }

    #[test]
    fn snapshot_ends_with_the_software_keyboard_while_it_shows() {
        let frame = Bounds::new(
            Point::new(Points(0.0), Points(500.0)),
            Size::new(Points(390.0), Points(344.0)),
        );
        let snapshot = keyboard_host(Ok(Some(frame))).snapshot();
        let keyboard = snapshot.nodes.last().unwrap();
        assert_eq!(keyboard.id, SOFTWARE_KEYBOARD_ID);
        assert_eq!(keyboard.role, "keyboard");
        assert!(!keyboard.enabled, "the keyboard is not an app control");
        assert_eq!(
            (
                keyboard.bounds.x,
                keyboard.bounds.y,
                keyboard.bounds.w,
                keyboard.bounds.h
            ),
            (0.0, 500.0, 390.0, 344.0)
        );

        for hidden in [Ok(None), Err("unknown".to_string())] {
            let snapshot = keyboard_host(hidden).snapshot();
            assert!(snapshot.ready);
            assert!(
                snapshot
                    .nodes
                    .iter()
                    .all(|node| node.id != SOFTWARE_KEYBOARD_ID),
                "no keyboard node while none shows or the host cannot tell"
            );
        }
    }

    #[test]
    fn mobile_hello_says_whether_it_reports_the_software_keyboard() {
        let lists = |host: NshAgentHost| {
            host.hello()
                .features
                .iter()
                .any(|name| name == SOFTWARE_KEYBOARD_FEATURE)
        };
        assert!(lists(keyboard_host(Ok(None))));
        assert!(!lists(keyboard_host(Err("unknown".into()))));
        assert!(!lists(snapshot_host(SnapshotScene(
            Ok(sample_nodes()),
            1,
            Default::default()
        ))));
    }

    #[test]
    fn desktop_hello_lists_paste() {
        let hello = snapshot_host_on(PlatformKind::Desktop).hello();
        assert!(hello.features.iter().any(|name| name == "paste"));
    }

    #[test]
    fn mobile_hello_lists_android_only_operations_only_on_android() {
        let hello = snapshot_host_on(PlatformKind::Mobile).hello();
        // Paste comes from every mobile driver — the iOS driver runs on
        // macOS, so this is not an Android-only operation.
        assert!(hello.features.iter().any(|name| name == "paste"));
        for feature in [
            "system.rotate",
            "system.keyboard_show",
            "system.keyboard_hide",
            "system.background",
            "system.foreground",
        ] {
            assert_eq!(
                hello.features.iter().any(|name| name == feature),
                cfg!(target_os = "android"),
                "{feature}"
            );
        }
    }

    #[test]
    fn system_background_and_foreground_dispatch_to_the_native() {
        for action in [
            gpui_agent::SystemAction::Background,
            gpui_agent::SystemAction::Foreground,
        ] {
            let mut host = snapshot_host(SnapshotScene(Ok(sample_nodes()), 1, Default::default()));
            let answer = host.dispatch(&Op::System {
                action,
                value: None,
            });
            // The test native has no lifecycle operations of its own, so
            // the platform default answers: the dispatch reached the native
            // rather than an unsupported_op at the adapter.
            let error = answer.unwrap_err();
            assert!(
                error.contains("not supported on this platform"),
                "{action:?}: {error}"
            );
        }
    }

    #[test]
    fn rotate_rejects_values_other_than_portrait_or_landscape() {
        let mut host = snapshot_host(SnapshotScene(Ok(sample_nodes()), 1, Default::default()));
        let error = host
            .dispatch(&Op::System {
                action: gpui_agent::SystemAction::Rotate,
                value: Some("sideways".into()),
            })
            .unwrap_err();
        assert!(error.contains("portrait"));
        assert!(error.contains("landscape"));
    }

    #[test]
    fn a_press_operation_reaches_the_agent_like_the_invoke_it_replaces() {
        let mut nodes = sample_nodes();
        let visible = nodes.iter_mut().find(|node| node.id == 3).unwrap();
        visible.enabled = true;
        visible.pressable = true;
        let presses = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut native = SnapshotNative::new(true, None, false);
        native.presses = presses.clone();
        let mut host =
            snapshot_host_with_native(SnapshotScene(Ok(nodes), 1, Default::default()), native);

        host.dispatch(&Op::Press {
            target: Some("visible".into()),
            x: None,
            y: None,
            within: None,
            expect_fingerprint: None,
            button: gpui_agent::PressButton::Primary,
            modifiers: Vec::new(),
        })
        .unwrap();

        assert_eq!(
            *presses.lock().unwrap(),
            vec![Point::new(Points(10.0), Points(10.0))]
        );
    }

    #[test]
    fn a_scroll_cleared_press_reports_the_scroll_count() {
        let mut nodes = sample_nodes();
        let visible = nodes.iter_mut().find(|node| node.id == 3).unwrap();
        visible.enabled = true;
        visible.pressable = true;
        visible.parent = Some(42);
        let mut scroller = SemanticNode::default();
        scroller.id = 42;
        scroller.parent = Some(1);
        scroller.test_id = Some("scroller".into());
        scroller.scroll = true;
        let mut cover = SemanticNode::default();
        cover.id = 9;
        cover.parent = Some(1);
        cover.test_id = Some("cover".into());
        nodes.push(scroller);
        nodes.push(cover);
        let mut native = SnapshotNative::new(true, None, false);
        native.hit = Some(9);
        native.hit_after_scroll = Some(3);
        let scrolls = native.scrolls.clone();
        let mut host =
            snapshot_host_with_native(SnapshotScene(Ok(nodes), 1, Default::default()), native);

        let result = host
            .dispatch(&Op::Press {
                target: Some("visible".into()),
                x: None,
                y: None,
                within: None,
                expect_fingerprint: None,
                button: gpui_agent::PressButton::Primary,
                modifiers: Vec::new(),
            })
            .unwrap();

        assert_eq!(scrolls.lock().unwrap().len(), 1);
        assert_eq!(result.value, Some(serde_json::json!({"scrolled": 1})));
    }

    /// A host whose input `visible` (node 3, inside the scroller 42) sits under a cover (9) until one scroll, or under it
    /// for good when `clears` is false: it, and the scrolls made.
    fn input_under_a_cover(clears: bool) -> InputUnderCoverFixture {
        let mut nodes = sample_nodes();
        let visible = nodes.iter_mut().find(|node| node.id == 3).unwrap();
        visible.enabled = true;
        visible.input = true;
        visible.role = "textbox".into();
        visible.parent = Some(42);
        let mut scroller = SemanticNode::default();
        scroller.id = 42;
        scroller.parent = Some(1);
        scroller.test_id = Some("scroller".into());
        scroller.scroll = true;
        let mut cover = SemanticNode::default();
        cover.id = 9;
        cover.parent = Some(1);
        cover.test_id = Some("cover".into());
        nodes.push(scroller);
        nodes.push(cover);
        let mut native = SnapshotNative::new(true, Some(String::new()), false);
        native.hit = Some(9);
        native.hit_after_scroll = Some(if clears { 3 } else { 9 });
        let scrolls = native.scrolls.clone();
        let host =
            snapshot_host_with_native(SnapshotScene(Ok(nodes), 1, Default::default()), native);
        (host, scrolls)
    }

    fn set_value(target: &str, value: &str) -> Op {
        serde_json::from_value(
            serde_json::json!({"op": "set_value", "target": target, "value": value}),
        )
        .unwrap()
    }

    #[test]
    fn every_verb_that_scrolled_its_target_clear_says_so() {
        // Type, key with a target and set_value press their field first, through the same retry as a click: a
        // step that scrolled to reach it must say so, or a recipe written to fail there could pass unseen.
        for (verb, op) in [
            ("type", Op::type_text("visible", "x")),
            ("key", Op::key("visible", "Tab")),
            ("set_value", set_value("visible", "x")),
        ] {
            let (mut host, scrolls) = input_under_a_cover(true);
            let result = host.dispatch(&op).unwrap();
            assert_eq!(scrolls.lock().unwrap().len(), 1, "{verb}");
            assert_eq!(
                result.value,
                Some(serde_json::json!({"scrolled": 1})),
                "{verb}"
            );
        }
    }

    #[test]
    fn every_verb_refused_after_scrolling_says_how_often() {
        for (verb, op) in [
            ("type", Op::type_text("visible", "x")),
            ("key", Op::key("visible", "Tab")),
            ("set_value", set_value("visible", "x")),
        ] {
            let (mut host, _) = input_under_a_cover(false);
            let error = host.dispatch(&op).unwrap_err();
            assert!(error.starts_with("occluded_by: cover"), "{verb}: {error}");
            assert!(
                error.contains("scroll(s) towards the middle"),
                "{verb}: {error}"
            );
        }
    }

    #[test]
    fn a_request_that_did_not_scroll_reports_nothing_and_the_count_starts_over() {
        let (mut host, _) = input_under_a_cover(true);
        host.dispatch(&Op::type_text("visible", "x")).unwrap();
        // The field is clear now: the next request scrolls nothing and says nothing of the last one's scroll.
        let result = host.dispatch(&Op::type_text("visible", "y")).unwrap();
        assert_eq!(result.value, None);
    }

    #[test]
    fn a_scroll_count_joins_a_result_without_replacing_it() {
        let empty = with_scrolls(DispatchResult::empty(), 2);
        assert_eq!(empty.value, Some(serde_json::json!({"scrolled": 2})));
        let object = with_scrolls(
            DispatchResult::json(serde_json::json!({"changed": true})),
            1,
        );
        assert_eq!(
            object.value,
            Some(serde_json::json!({"changed": true, "scrolled": 1}))
        );
        let own = with_scrolls(DispatchResult::json(serde_json::json!({"scrolled": 1})), 1);
        assert_eq!(own.value, Some(serde_json::json!({"scrolled": 1})));
        assert_eq!(with_scrolls(DispatchResult::empty(), 0).value, None);
    }

    /// A host over the sample tree whose `visible` (node 3, 10 by 10 at
    /// (5, 5)) is pressable: it, and the points pressed.
    fn pressable_visible_host() -> (NshAgentHost, Arc<std::sync::Mutex<Vec<Point<Points>>>>) {
        let mut nodes = sample_nodes();
        let visible = nodes.iter_mut().find(|node| node.id == 3).unwrap();
        visible.enabled = true;
        visible.pressable = true;
        let presses = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut native = SnapshotNative::new(true, None, false);
        native.presses = presses.clone();
        let host =
            snapshot_host_with_native(SnapshotScene(Ok(nodes), 1, Default::default()), native);
        (host, presses)
    }

    fn press_within(target: Option<&str>, x: f64, y: f64) -> Op {
        Op::Press {
            target: target.map(Into::into),
            x: None,
            y: None,
            within: Some(gpui_agent::protocol::PointOffset { x, y }),
            expect_fingerprint: None,
            button: gpui_agent::PressButton::Primary,
            modifiers: Vec::new(),
        }
    }

    #[test]
    fn a_press_within_its_target_lands_at_that_point_of_it() {
        let (mut host, presses) = pressable_visible_host();
        host.dispatch(&press_within(Some("visible"), 2.0, 3.0))
            .unwrap();
        assert_eq!(
            *presses.lock().unwrap(),
            vec![Point::new(Points(7.0), Points(8.0))]
        );
    }

    #[test]
    fn a_press_within_refuses_a_point_outside_its_target_or_no_target() {
        let (mut host, presses) = pressable_visible_host();
        let error = host
            .dispatch(&press_within(Some("visible"), 10.0, 3.0))
            .unwrap_err();
        assert!(error.contains("outside the node"), "{error}");
        let error = host.dispatch(&press_within(None, 2.0, 3.0)).unwrap_err();
        assert!(error.contains("needs a target"), "{error}");
        assert!(presses.lock().unwrap().is_empty());
    }

    /// A host whose `visible` node takes context-menu presses on a capable
    /// fake backend: it and the recorded right clicks / modifier holds.
    fn secondary_capable_host() -> SecondaryCapableFixture {
        let mut nodes = sample_nodes();
        let visible = nodes.iter_mut().find(|node| node.id == 3).unwrap();
        visible.enabled = true;
        visible.context_menu = true;
        let mut native = SnapshotNative::new(true, None, false);
        native.input_capabilities = true;
        let right_clicks = native.right_clicks.clone();
        let holds = native.holds.clone();
        let keys = native.keys.clone();
        let host =
            snapshot_host_with_native(SnapshotScene(Ok(nodes), 1, Default::default()), native);
        (host, right_clicks, holds, keys)
    }

    #[test]
    fn hello_lists_new_input_features_only_when_the_backend_supports_both_halves() {
        let host = snapshot_host_with_native(
            SnapshotScene(Ok(sample_nodes()), 1, Default::default()),
            SnapshotNative::new(true, None, false),
        );
        let hello = host.hello();
        assert!(!hello.features.iter().any(|name| name == "secondary_press"));
        assert!(!hello.features.iter().any(|name| name == "modifiers"));

        let (host, ..) = secondary_capable_host();
        let hello = host.hello();
        for feature in ["secondary_press", "modifiers"] {
            assert!(hello.features.iter().any(|name| name == feature));
        }
    }

    #[test]
    fn shaped_presses_and_keys_reach_their_native_paths_without_field_loss() {
        let (mut host, right_clicks, holds, keys) = secondary_capable_host();
        host.dispatch(&Op::Press {
            target: Some("visible".into()),
            x: None,
            y: None,
            within: None,
            expect_fingerprint: None,
            button: gpui_agent::PressButton::Secondary,
            modifiers: vec![
                gpui_agent::KeyModifier::Shift,
                gpui_agent::KeyModifier::Ctrl,
            ],
        })
        .unwrap();
        assert_eq!(right_clicks.lock().unwrap().len(), 1);
        assert_eq!(
            *holds.lock().unwrap(),
            vec![
                ("ctrl+shift".to_string(), true),
                ("ctrl+shift".to_string(), false)
            ]
        );

        host.dispatch(&Op::Key {
            target: "visible".into(),
            key: "a".into(),
            delivery: gpui_agent::DeliveryMode::Semantic,
            modifiers: vec![gpui_agent::KeyModifier::Ctrl],
            expect_fingerprint: None,
        })
        .unwrap();
        assert_eq!(
            keys.lock().unwrap().last().map(String::as_str),
            Some("ctrl+a")
        );

        let error = host
            .dispatch(&Op::Key {
                target: "visible".into(),
                key: "ctrl+a".into(),
                delivery: gpui_agent::DeliveryMode::Semantic,
                modifiers: vec![gpui_agent::KeyModifier::Shift],
                expect_fingerprint: None,
            })
            .unwrap_err();
        assert!(error.contains("already has modifiers"), "{error}");
    }

    #[test]
    fn virtual_delivery_is_honestly_refused_without_dispatching_input() {
        let mut nodes = sample_nodes();
        let visible = nodes.iter_mut().find(|node| node.id == 3).unwrap();
        visible.enabled = true;
        visible.pressable = true;
        visible.input = true;
        visible.role = "textbox".into();
        let mut native = SnapshotNative::new(true, Some(String::new()), false);
        native.input_capabilities = true;
        let presses = native.presses.clone();
        let holds = native.holds.clone();
        let keys = native.keys.clone();
        let mut host =
            snapshot_host_with_native(SnapshotScene(Ok(nodes), 1, Default::default()), native);

        for op in [
            Op::Click {
                target: "visible".into(),
                delivery: gpui_agent::DeliveryMode::Virtual,
                modifiers: Vec::new(),
                expect_fingerprint: None,
            },
            Op::Click {
                target: "visible".into(),
                delivery: gpui_agent::DeliveryMode::Virtual,
                modifiers: vec![gpui_agent::KeyModifier::Ctrl],
                expect_fingerprint: None,
            },
            Op::Key {
                target: "visible".into(),
                key: "a".into(),
                delivery: gpui_agent::DeliveryMode::Virtual,
                modifiers: vec![gpui_agent::KeyModifier::Ctrl],
                expect_fingerprint: None,
            },
            Op::Type {
                target: "visible".into(),
                text: "hi".into(),
                delivery: gpui_agent::DeliveryMode::Virtual,
                expect_fingerprint: None,
                placement: Default::default(),
            },
        ] {
            let error = host.dispatch(&op).unwrap_err();
            assert!(
                error.starts_with(gpui_agent::VIRTUAL_UNAVAILABLE),
                "{op:?}: {error}"
            );
        }
        assert!(presses.lock().unwrap().is_empty());
        assert!(holds.lock().unwrap().is_empty());
        assert!(keys.lock().unwrap().is_empty());
    }

    #[test]
    fn legacy_invoke_cannot_smuggle_shaped_press_fields() {
        let (mut host, right_clicks, ..) = secondary_capable_host();
        for args in [
            serde_json::json!({"target":"visible","button":"secondary"}),
            serde_json::json!({"target":"visible","modifiers":["ctrl"]}),
        ] {
            let error = host
                .dispatch(&Op::Invoke {
                    name: "press".into(),
                    args,
                })
                .unwrap_err();
            assert!(error.contains("cannot carry"), "{error}");
        }
        assert!(right_clicks.lock().unwrap().is_empty());
    }

    #[test]
    fn hello_lists_press_within_and_assert_states_on_every_platform() {
        for platform in [
            PlatformKind::Desktop,
            PlatformKind::Mobile,
            PlatformKind::Web,
        ] {
            let agent = Arc::new(Agent::requiring_native_hit_test(
                Arc::new(SnapshotScene(Ok(sample_nodes()), 1, Default::default())),
                Box::new(SnapshotNative::new(true, None, false)),
            ));
            let hello = NshAgentHost::new("test", platform, agent).unwrap().hello();
            for feature in ["press_within", "assert_states"] {
                assert!(
                    hello.features.iter().any(|name| name == feature),
                    "{platform:?}: {feature}"
                );
            }
        }
    }

    #[test]
    fn mobile_swipe_dispatch_reaches_native_drag() {
        let mut nodes = sample_nodes();
        nodes.iter_mut().find(|node| node.id == 3).unwrap().enabled = true;
        let drags = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut native = SnapshotNative::new(true, None, false);
        native.drags = drags.clone();
        let agent = Arc::new(Agent::requiring_native_hit_test(
            Arc::new(SnapshotScene(Ok(nodes), 1, Default::default())),
            Box::new(native),
        ));
        let mut host = NshAgentHost::new("test", PlatformKind::Mobile, agent).unwrap();

        host.dispatch(&Op::Swipe {
            target: Some("visible".into()),
            direction: gpui_agent::SwipeDirection::Down,
            distance: Some(20.0),
        })
        .unwrap();

        assert_eq!(
            *drags.lock().unwrap(),
            vec![(
                Point::new(Points(10.0), Points(10.0)),
                Point::new(Points(10.0), Points(30.0)),
            )]
        );
    }

    #[test]
    fn semantic_ids_are_unique_even_when_test_ids_collide_with_fallbacks() {
        let mut identified = SemanticNode::default();
        identified.id = 1;
        identified.test_id = Some("n2".into());
        identified.role = "button".into();
        let mut fallback = SemanticNode::default();
        fallback.id = 2;
        let mut duplicate = SemanticNode::default();
        duplicate.id = 3;
        duplicate.test_id = Some("n2".into());
        let mut collision = SemanticNode::default();
        collision.id = 4;
        collision.test_id = Some("n2#2".into());
        let ids = stable_ids(&[identified, fallback, duplicate, collision]);
        assert_eq!(ids.get(&1).map(String::as_str), Some("n2#1"));
        assert_eq!(ids.get(&2).map(String::as_str), Some("n2#2"));
        assert_eq!(ids.get(&3).map(String::as_str), Some("n2#3"));
        assert_eq!(ids.get(&4).map(String::as_str), Some("n2#2#4"));
        assert_eq!(
            viewport_size(&serde_json::json!({"preset": "phone"})).unwrap(),
            (390.0, 844.0)
        );
        assert!(viewport_size(&serde_json::json!({"width": 0, "height": 10})).is_err());
        assert!(optional_point(&serde_json::json!({"x": 1})).is_err());
        assert_eq!(
            optional_point(&serde_json::json!({"x": 2, "y": 3})).unwrap(),
            Some(Point::new(Points(2.0), Points(3.0)))
        );
        assert!(number_arg(&serde_json::json!({"dx": "bad"}), "dx").is_err());
        assert!(number_arg(&serde_json::json!({"dx": 1e300}), "dx").is_err());
    }

    #[test]
    fn quit_menu_shortcuts_require_confirmation() {
        let mut binding = SemanticKeybinding::default();
        binding.id = "menu.File/Quit#1".into();
        binding.chord = "cmd+q".into();
        binding.label = Some("Quit".into());
        binding.menu_path = Some(vec!["File".into(), "Quit".into()]);
        let info = keybinding_info(&binding);
        assert!(gpui_agent::binding_is_dangerous(&info));
        binding.label = Some("Save".into());
        binding.chord = "ctrl+s".into();
        assert!(!keybinding_info(&binding).dangerous);
    }

    #[test]
    fn snapshot_reports_checked_states() {
        let mut nodes = sample_nodes();
        nodes[1].role = "checkbox".into();
        nodes[1].states.push("unchecked".into());
        nodes[2].role = "checkbox".into();
        nodes[2].states.push("checked".into());
        let host = snapshot_host(SnapshotScene(Ok(nodes), 1, Default::default()));

        let snapshot = host.snapshot();

        assert_eq!(snapshot.nodes[0].checked, None);
        assert_eq!(snapshot.nodes[0].children[0].checked, Some(false));
        assert_eq!(snapshot.nodes[0].children[1].checked, Some(true));
    }

    #[test]
    fn an_occluder_is_named_by_the_view_a_press_there_goes_to() {
        // A pressable pill (5) whose icon (6) has no test id; a plain
        // overlay (7) that nothing presses through.
        let mut nodes = sample_nodes();
        let mut pill = SemanticNode::default();
        pill.id = 5;
        pill.parent = Some(1);
        pill.test_id = Some("pill".into());
        pill.pressable = true;
        let mut icon = SemanticNode::default();
        icon.id = 6;
        icon.parent = Some(5);
        let mut overlay = SemanticNode::default();
        overlay.id = 7;
        overlay.parent = Some(1);
        nodes.extend([pill, icon, overlay]);

        let named = |error: &str| name_occluder(error.to_owned(), &nodes);
        assert_eq!(named("occluded_by: 6"), "occluded_by: pill (its n6)");
        assert_eq!(named("occluded_by: 5"), "occluded_by: pill");
        assert_eq!(named("occluded_by: 7"), "occluded_by: n7");
        assert_eq!(named("occluded_by: 3"), "occluded_by: visible");
        // A view the tree does not know, other refusals and the keyboard's
        // stay as they are.
        assert_eq!(named("occluded_by: 99"), "occluded_by: 99");
        assert_eq!(named("`x` is offscreen"), "`x` is offscreen");
        let keyboard = "occluded_by: software keyboard (a press lands on a key)";
        assert_eq!(named(keyboard), keyboard);
    }

    #[test]
    fn mobile_swipe_default_distance_stays_inside_the_viewport() {
        // Node 5 fills a 5pt sliver at the bottom of a 50pt viewport: an
        // unclamped 40% default (20pt) would swipe past the screen edge.
        let mut nodes = sample_nodes();
        let mut sliver = SemanticNode::default();
        sliver.id = 5;
        sliver.parent = Some(1);
        sliver.test_id = Some("sliver".into());
        sliver.enabled = true;
        nodes.push(sliver);
        let drags: DragRecords = Arc::default();
        let mut native = SnapshotNative::new(true, None, false);
        native.drags = drags.clone();
        native.hit = Some(5);
        let agent = Arc::new(Agent::requiring_native_hit_test(
            Arc::new(SnapshotScene(Ok(nodes), 1, Default::default())),
            Box::new(native),
        ));
        let mut host = NshAgentHost::new("test", PlatformKind::Mobile, agent).unwrap();

        host.dispatch(&Op::Swipe {
            target: Some("sliver".into()),
            direction: gpui_agent::SwipeDirection::Down,
            distance: None,
        })
        .unwrap();

        assert_eq!(
            *drags.lock().unwrap(),
            vec![(
                Point::new(Points(25.0), Points(47.5)),
                Point::new(Points(25.0), Points(49.0))
            )]
        );
    }

    #[cfg(feature = "dev-agent")]
    #[test]
    fn dropping_the_worker_closes_its_connections() {
        let host = snapshot_host(SnapshotScene(Ok(sample_nodes()), 1, Default::default()));
        let handle = spawn_worker("127.0.0.1:0".parse().unwrap(), "token".into(), host).unwrap();
        let mut client = gpui_agent::AgentClient::connect(handle.local_addr()).with_token("token");
        client.call(&Op::Hello).unwrap();

        drop(handle);

        // The established connection stops dispatching once the worker
        // is dropped; the next call fails instead of being served.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while client.call(&Op::Hello).is_ok() {
            assert!(
                std::time::Instant::now() < deadline,
                "connection keeps dispatching after the worker was dropped"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[cfg(feature = "dev-agent")]
    #[test]
    fn a_timed_wait_does_not_block_other_clients() {
        let host = snapshot_host(SnapshotScene(Ok(sample_nodes()), 1, Default::default()));
        let handle = spawn_worker("127.0.0.1:0".parse().unwrap(), "token".into(), host).unwrap();
        let addr = handle.local_addr();

        // One client waits on a node that never appears: it keeps polling
        // until its 10 s deadline.
        let mut waiting = gpui_agent::AgentClient::connect(addr).with_token("token");
        let waiter = std::thread::spawn(move || {
            waiting.call(&Op::WaitUntil {
                timeout_ms: 10_000,
                spec: gpui_agent::AssertSpec {
                    target: "n9999".into(),
                    ..Default::default()
                },
            })
        });
        // Give the wait time to reach its first poll.
        std::thread::sleep(std::time::Duration::from_millis(100));

        // A second client must be served while the first still waits: holding
        // the host lock for the whole wait would block this call for 10 s.
        let mut second = gpui_agent::AgentClient::connect(addr).with_token("token");
        let started = std::time::Instant::now();
        let hello = second.call(&Op::Hello).expect("hello dispatches");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "second client blocked behind a timed wait"
        );
        assert!(hello.ok, "{hello:?}");

        // Dropping the worker interrupts the still-running wait.
        drop(handle);
        let result = waiter.join().expect("waiter thread");
        assert!(
            result.is_err(),
            "timed wait kept running after drop: {result:?}"
        );
    }
}
