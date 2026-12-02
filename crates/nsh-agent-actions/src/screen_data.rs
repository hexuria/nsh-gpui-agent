use nsh_core::{
    AccessibilityRole, Checked, EventKind, NodeId, ViewKind,
    geometry::{Bounds, Points},
};
use nsh_testing::{MountedView, Screen};

pub(super) trait ScreenData {
    fn mounted(&self, id: NodeId) -> Option<ViewData<'_>>;
    fn children(&self, id: NodeId) -> &[NodeId];
    fn stack_screens(&self, id: NodeId) -> Vec<NodeId>;
}

impl ScreenData for Screen {
    fn mounted(&self, id: NodeId) -> Option<ViewData<'_>> {
        self.mounted(id).map(ViewData)
    }
    fn children(&self, id: NodeId) -> &[NodeId] {
        self.children(id)
    }
    fn stack_screens(&self, id: NodeId) -> Vec<NodeId> {
        self.stack_screens(id)
    }
}

pub(super) struct ViewData<'a>(MountedView<'a>);

pub(super) struct State {
    pub checked: Option<Checked>,
    pub busy: bool,
    pub expanded: Option<bool>,
}

pub(super) struct Span<'a> {
    pub view: NodeId,
    pub text: &'a str,
    pub start: u32,
    pub end: u32,
}

pub(super) struct Value<'a> {
    pub text: Option<&'a str>,
    pub now: Option<f32>,
}

impl ViewData<'_> {
    pub(super) fn hidden(&self) -> bool {
        self.0.hidden()
    }
    pub(super) fn accessibility_hidden(&self) -> bool {
        self.0.accessibility_hidden()
    }
    pub(super) fn disabled(&self) -> bool {
        self.0.disabled()
    }
    pub(super) fn secure(&self) -> bool {
        self.0.secure()
    }
    pub(super) fn selected(&self) -> bool {
        self.0.selected()
    }
    pub(super) fn clips(&self) -> bool {
        self.0.clips()
    }
    pub(super) fn scrolls(&self) -> bool {
        self.0.scrolls()
    }
    pub(super) fn canvas_node(&self) -> bool {
        self.0.canvas_node()
    }
    pub(super) fn test_id(&self) -> Option<&str> {
        self.0.test_id()
    }
    pub(super) fn label(&self) -> Option<&str> {
        self.0.label()
    }
    pub(super) fn text(&self) -> Option<&str> {
        self.0.text()
    }
    pub(super) fn input_text(&self) -> Option<&str> {
        self.0.input_text()
    }
    pub(super) fn accessibility_hint(&self) -> Option<&str> {
        self.0.accessibility_hint()
    }
    pub(super) fn parent(&self) -> Option<NodeId> {
        self.0.parent()
    }
    pub(super) fn accessible(&self) -> Option<bool> {
        self.0.accessible()
    }
    pub(super) fn listens(&self, event: EventKind) -> bool {
        self.0.events().contains(event)
    }
    pub(super) fn kind(&self) -> Option<ViewKind> {
        self.0.kind()
    }
    pub(super) fn role(&self) -> AccessibilityRole {
        self.0.role()
    }
    pub(super) fn frame(&self) -> Bounds<Points> {
        self.0.frame()
    }
    pub(super) fn accessibility_state(&self) -> State {
        let state = self.0.accessibility_state();
        State {
            checked: state.checked,
            busy: state.busy,
            expanded: state.expanded,
        }
    }
    pub(super) fn accessibility_value(&self) -> Option<Value<'_>> {
        self.0.accessibility_value().map(|value| Value {
            text: value.text.as_deref(),
            now: value.now,
        })
    }
    pub(super) fn span(&self) -> Option<Span<'_>> {
        self.0.span().map(|span| Span {
            view: span.view,
            text: span.text,
            start: span.start,
            end: span.end,
        })
    }
}
