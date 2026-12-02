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
        self.mounted(id).map(ViewData::Mounted)
    }
    fn children(&self, id: NodeId) -> &[NodeId] {
        self.children(id)
    }
    fn stack_screens(&self, id: NodeId) -> Vec<NodeId> {
        self.stack_screens(id)
    }
}
pub(super) enum ViewData<'a> {
    Mounted(MountedView<'a>),
}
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
        match self {
            Self::Mounted(v) => v.hidden(),
        }
    }
    pub(super) fn accessibility_hidden(&self) -> bool {
        match self {
            Self::Mounted(v) => v.accessibility_hidden(),
        }
    }
    pub(super) fn disabled(&self) -> bool {
        match self {
            Self::Mounted(v) => v.disabled(),
        }
    }
    pub(super) fn secure(&self) -> bool {
        match self {
            Self::Mounted(v) => v.secure(),
        }
    }
    pub(super) fn selected(&self) -> bool {
        match self {
            Self::Mounted(v) => v.selected(),
        }
    }
    pub(super) fn clips(&self) -> bool {
        match self {
            Self::Mounted(v) => v.clips(),
        }
    }
    pub(super) fn scrolls(&self) -> bool {
        match self {
            Self::Mounted(v) => v.scrolls(),
        }
    }
    pub(super) fn canvas_node(&self) -> bool {
        match self {
            Self::Mounted(v) => v.canvas_node(),
        }
    }
    pub(super) fn test_id(&self) -> Option<&str> {
        match self {
            Self::Mounted(v) => v.test_id(),
        }
    }
    pub(super) fn label(&self) -> Option<&str> {
        match self {
            Self::Mounted(v) => v.label(),
        }
    }
    pub(super) fn text(&self) -> Option<&str> {
        match self {
            Self::Mounted(v) => v.text(),
        }
    }
    pub(super) fn input_text(&self) -> Option<&str> {
        match self {
            Self::Mounted(v) => v.input_text(),
        }
    }
    pub(super) fn accessibility_hint(&self) -> Option<&str> {
        match self {
            Self::Mounted(v) => v.accessibility_hint(),
        }
    }
    pub(super) fn parent(&self) -> Option<NodeId> {
        match self {
            Self::Mounted(v) => v.parent(),
        }
    }
    pub(super) fn accessible(&self) -> Option<bool> {
        match self {
            Self::Mounted(v) => v.accessible(),
        }
    }
    pub(super) fn listens(&self, event: EventKind) -> bool {
        match self {
            Self::Mounted(v) => v.events().contains(event),
        }
    }
    pub(super) fn kind(&self) -> Option<ViewKind> {
        match self {
            Self::Mounted(v) => v.kind(),
        }
    }
    pub(super) fn role(&self) -> AccessibilityRole {
        match self {
            Self::Mounted(v) => v.role(),
        }
    }
    pub(super) fn frame(&self) -> Bounds<Points> {
        match self {
            Self::Mounted(v) => v.frame(),
        }
    }
    pub(super) fn accessibility_state(&self) -> State {
        match self {
            Self::Mounted(v) => {
                let s = v.accessibility_state();
                State {
                    checked: s.checked,
                    busy: s.busy,
                    expanded: s.expanded,
                }
            }
        }
    }
    pub(super) fn accessibility_value(&self) -> Option<Value<'_>> {
        match self {
            Self::Mounted(v) => v.accessibility_value().map(|v| Value {
                text: v.text.as_deref(),
                now: v.now,
            }),
        }
    }
    pub(super) fn span(&self) -> Option<Span<'_>> {
        match self {
            Self::Mounted(v) => v.span().map(|v| Span {
                view: v.view,
                text: v.text,
                start: v.start,
                end: v.end,
            }),
        }
    }
}
