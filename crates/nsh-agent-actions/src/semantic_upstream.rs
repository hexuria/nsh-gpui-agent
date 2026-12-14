//! The semantic tree built from upstream NSH's public [`Scene`] queries.
//!
//! Upstream v0.8.0 intentionally exposes accessibility nodes without engine
//! ids and layout only one selector at a time. This module resolves each
//! accessible node back to its engine id through the same selector vocabulary
//! a test uses. That is necessarily partial: test ids, event masks, exact
//! view kinds, keymaps/menus, scroll metadata, text spans and canvas nodes are
//! not in the public answers. Those exact-tree inputs use the `dev-surface`
//! feature with the development-surface kit.

use std::collections::HashMap;

use nsh_core::{Checked, NodeId};
use nsh_dev::protocol::{AccessibilityNode, PickTarget, ViewLayout};
use nsh_testing::{Pick, agent::Scene};

use crate::{SemanticNode, SemanticTarget};

struct Entry<'a> {
    node: &'a AccessibilityNode,
    parent: Option<usize>,
    key: Option<String>,
    ordinal: usize,
}

pub(super) fn upstream_semantic_tree(scene: &impl Scene) -> Result<Vec<SemanticNode>, String> {
    let Some(root) = scene.accessibility(None)? else {
        return Ok(Vec::new());
    };
    let mut entries = Vec::new();
    flatten(&root, None, &mut entries);
    let mut totals = HashMap::<String, usize>::new();
    for entry in &entries {
        if let Some(key) = &entry.key {
            *totals.entry(key.clone()).or_default() += 1;
        }
    }
    let mut seen = HashMap::<String, usize>::new();
    let mut resolved = Vec::new();
    for entry in &mut entries {
        let Some(key) = &entry.key else {
            resolved.push(None);
            continue;
        };
        let ordinal = seen.entry(key.clone()).or_insert(0);
        entry.ordinal = *ordinal;
        *ordinal += 1;
        let total = totals.get(key).copied().unwrap_or(1);
        resolved.push(resolve(scene, entry.node, key, entry.ordinal, total)?);
    }

    let mut out = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let Some(id) = resolved[index] else {
            continue;
        };
        let parent = entry.parent.and_then(|parent| resolved[parent]);
        let layout = scene.layout(&format!("view:{id}"))?;
        if layout.as_ref().is_some_and(|layout| layout.hidden) {
            continue;
        }
        out.push(semantic_node(id, parent, entry.node, layout.as_ref()));
    }
    Ok(out)
}

fn flatten<'a>(node: &'a AccessibilityNode, parent: Option<usize>, out: &mut Vec<Entry<'a>>) {
    let index = out.len();
    out.push(Entry {
        node,
        parent,
        key: key(node),
        ordinal: 0,
    });
    for child in &node.children {
        flatten(child, Some(index), out);
    }
}

fn key(node: &AccessibilityNode) -> Option<String> {
    if let Some(label) = &node.label {
        return Some(format!("label\0{label}"));
    }
    let role = node.role.as_deref().unwrap_or("generic");
    if node.role.is_some() || !node.name.is_empty() {
        return Some(format!("role\0{role}\0{}", node.name));
    }
    None
}

fn resolve(
    scene: &impl Scene,
    node: &AccessibilityNode,
    key: &str,
    ordinal: usize,
    total: usize,
) -> Result<Option<NodeId>, String> {
    let mut parts = key.split('\0');
    let kind = parts.next().unwrap_or_default();
    let mut selector = match kind {
        "label" => parts.next().map(|label| format!("label:{label}")),
        "role" => match (parts.next(), parts.next()) {
            (Some(role), Some(name)) if !name.is_empty() => Some(format!("role:{role}[{name}]")),
            (Some(role), _) => Some(format!("role:{role}")),
            _ => None,
        },
        _ => None,
    };
    if let Some(written) = &mut selector {
        if total > 1 {
            written.push_str(&format!(" >> nth={ordinal}"));
        }
        if written.contains(" >> nth=")
            && !written.starts_with("role:")
            && !written.starts_with("label:")
        {
            return Ok(None);
        }
    }
    let Some(selector) = selector else {
        return Ok(None);
    };
    // Exact selectors cannot represent every possible label/name (notably a
    // chain separator or a closing bracket in a role name). Such a node is a
    // public-API loss rather than a wrong id guess.
    if selector.contains(" ] ")
        || selector.contains(" >> ") && !selector.ends_with(char::is_numeric)
    {
        return Ok(None);
    }
    match scene.pick(&selector, PickTarget::View)? {
        Pick::One(id) => Ok(Some(id)),
        _ => Ok(None),
    }
    .and_then(|id| {
        if node.role.as_deref() == Some("textbox") && id.is_none() {
            // Composite inputs are the one place the public API has a
            // selector-to-input lookup. It still names the engine input, not
            // its container.
            scene.input_id(&selector)
        } else {
            Ok(id)
        }
    })
}

/// The bounds a [`ViewLayout`] answer carries, in root points.
fn view_layout_bounds(
    layout: &ViewLayout,
) -> nsh_core::geometry::Bounds<nsh_core::geometry::Points> {
    nsh_core::geometry::Bounds::new(
        nsh_core::geometry::point(
            nsh_core::geometry::Points(layout.x),
            nsh_core::geometry::Points(layout.y),
        ),
        nsh_core::geometry::Size::new(
            nsh_core::geometry::Points(layout.width),
            nsh_core::geometry::Points(layout.height),
        ),
    )
}

fn semantic_node(
    id: NodeId,
    parent: Option<NodeId>,
    node: &AccessibilityNode,
    layout: Option<&ViewLayout>,
) -> SemanticNode {
    let role = node.role.as_deref().unwrap_or("generic");
    let mut states = Vec::new();
    if node.disabled {
        states.push("disabled".to_owned());
    }
    if node.selected {
        states.push("selected".to_owned());
    }
    if let Some(checked) = checked(node.checked.as_deref()) {
        states.push(match checked {
            Checked::False => "unchecked".to_owned(),
            Checked::True => "checked".to_owned(),
            Checked::Mixed => "mixed".to_owned(),
        });
    }
    if node.busy {
        states.push("busy".to_owned());
    }
    if let Some(expanded) = node.expanded {
        states.push(if expanded { "expanded" } else { "collapsed" }.to_owned());
    }
    SemanticNode {
        id,
        parent,
        test_id: None,
        frame: layout.map(view_layout_bounds),
        core_scroll_offset: None,
        role: role.to_owned(),
        label: node
            .label
            .clone()
            .or_else(|| (!node.name.is_empty()).then(|| node.name.clone())),
        hint: node.description.clone(),
        value: node.value.clone(),
        enabled: !node.disabled,
        selected: node.selected,
        grouped: node.label.is_some(),
        clipping: false,
        modal: matches!(role, "dialog" | "alertdialog"),
        input: matches!(role, "textbox" | "search" | "combobox" | "spinbutton"),
        scroll: matches!(role, "scrollbar"),
        pressable: matches!(
            role,
            "button"
                | "link"
                | "menuitem"
                | "tab"
                | "checkbox"
                | "radio"
                | "switch"
                | "option"
                | "imagebutton"
                | "keyboardkey"
        ),
        long_press: false,
        touch: false,
        context_menu: false,
        states,
        native_target: SemanticTarget::View,
        hidden_descendants: Vec::new(),
        hidden_press_owners: Vec::new(),
        hidden_hold_owners: Vec::new(),
        hidden_context_menu_owners: Vec::new(),
        hidden_text_spans: Vec::new(),
    }
}

fn checked(value: Option<&str>) -> Option<Checked> {
    match value {
        Some("true") => Some(Checked::True),
        Some("false") => Some(Checked::False),
        Some("mixed") => Some(Checked::Mixed),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use nsh_core::geometry::{Bounds, Point, Points, Size};

    use super::*;

    fn layout_frame(x: f32) -> Option<Bounds<Points>> {
        Some(Bounds::new(
            Point::new(Points(x), Points(0.0)),
            Size::new(Points(20.0), Points(20.0)),
        ))
    }

    fn node(
        role: Option<&str>,
        label: Option<&str>,
        name: &str,
        children: Vec<AccessibilityNode>,
    ) -> AccessibilityNode {
        serde_json::from_value(serde_json::json!({
            "role": role,
            "label": label,
            "name": name,
            "disabled": false,
            "selected": false,
            "checked": null,
            "expanded": null,
            "pressed": null,
            "value": null,
            "level": null,
            "description": null,
            "children": children,
        }))
        .expect("accessibility fixture")
    }

    #[test]
    fn accessibility_keys_carry_the_public_identity() {
        let button = node(Some("button"), None, "Save", vec![]);
        let labelled = node(Some("group"), Some("Panel"), "Panel", vec![button]);
        assert_eq!(key(&labelled).as_deref(), Some("label\0Panel"));
        let child = &labelled.children[0];
        assert_eq!(key(child).as_deref(), Some("role\0button\0Save"));
    }

    #[test]
    fn public_accessibility_fields_map_to_semantic_states() {
        let mut a11y = node(Some("checkbox"), None, "Enabled", vec![]);
        a11y.checked = Some("true".into());
        a11y.expanded = Some(false);
        a11y.busy = true;
        a11y.selected = true;
        let semantic = semantic_node(42, Some(1), &a11y, None);
        assert_eq!(semantic.id, 42);
        assert_eq!(semantic.parent, Some(1));
        assert_eq!(semantic.role, "checkbox");
        assert_eq!(semantic.label.as_deref(), Some("Enabled"));
        assert!(semantic.pressable);
        assert!(semantic.states.iter().any(|s| s == "checked"));
        assert!(semantic.states.iter().any(|s| s == "collapsed"));
        assert!(semantic.states.iter().any(|s| s == "busy"));
        assert!(
            semantic.test_id.is_none(),
            "upstream accessibility does not expose test ids"
        );
    }

    fn a11y_json(value: serde_json::Value) -> AccessibilityNode {
        serde_json::from_value(value).expect("accessibility fixture")
    }

    fn layout_json(x: f32, hidden: bool) -> serde_json::Value {
        serde_json::json!({
            "x": x,
            "y": 0.0,
            "width": 20.0,
            "height": 20.0,
            "hidden": hidden,
            "clipped": false,
        })
    }

    /// A recorded accessibility+layout pair resolves through the public
    /// selector answers to the portable tree. These rows also pin what is
    /// intentionally absent on clean upstream: test ids, exact event masks,
    /// clipping ownership and spans.
    #[test]
    fn recorded_accessibility_layout_pairs_make_the_public_tree() {
        use nsh_dev::protocol::{SceneQuery, TestStep};
        use nsh_testing::agent::RemoteScene;

        struct Case {
            accessibility: serde_json::Value,
            picks: &'static [(&'static str, NodeId)],
            layouts: &'static [(NodeId, bool)],
            expected: Vec<SemanticNode>,
        }

        let cases = vec![
            Case {
                accessibility: serde_json::json!({
                    "role": null, "label": null, "name": "", "disabled": false,
                    "selected": false, "checked": null, "expanded": null, "pressed": null,
                    "value": null, "level": null, "description": null,
                    "children": [{
                        "role": "button", "label": null, "name": "Save", "disabled": false,
                        "selected": false, "checked": null, "expanded": null, "pressed": null,
                        "value": null, "level": null, "description": null, "children": []
                    }]
                }),
                picks: &[("role:button[Save]", 7)],
                layouts: &[(7, false)],
                expected: vec![SemanticNode {
                    id: 7,
                    role: "button".into(),
                    label: Some("Save".into()),
                    enabled: true,
                    pressable: true,
                    frame: layout_frame(7.0),
                    ..SemanticNode::default()
                }],
            },
            Case {
                accessibility: serde_json::json!({
                    "role": null, "label": null, "name": "", "disabled": false,
                    "selected": false, "checked": null, "expanded": null, "pressed": null,
                    "value": null, "level": null, "description": null,
                    "children": [{
                        "role": "checkbox", "label": "Accepted", "name": "Accepted", "disabled": true,
                        "selected": true, "checked": "mixed", "expanded": false, "pressed": null,
                        "busy": true, "value": "2", "level": null, "description": "Required", "children": []
                    }]
                }),
                picks: &[("label:Accepted", 9)],
                layouts: &[(9, false)],
                expected: vec![SemanticNode {
                    id: 9,
                    role: "checkbox".into(),
                    label: Some("Accepted".into()),
                    hint: Some("Required".into()),
                    value: Some("2".into()),
                    enabled: false,
                    selected: true,
                    grouped: true,
                    pressable: true,
                    states: vec![
                        "disabled".into(),
                        "selected".into(),
                        "mixed".into(),
                        "busy".into(),
                        "collapsed".into(),
                    ],
                    frame: layout_frame(9.0),
                    ..SemanticNode::default()
                }],
            },
            Case {
                accessibility: serde_json::json!({
                    "role": null, "label": null, "name": "", "disabled": false,
                    "selected": false, "checked": null, "expanded": null, "pressed": null,
                    "value": null, "level": null, "description": null,
                    "children": [{
                        "role": "button", "label": null, "name": "Hidden", "disabled": false,
                        "selected": false, "checked": null, "expanded": null, "pressed": null,
                        "value": null, "level": null, "description": null, "children": []
                    }]
                }),
                picks: &[("role:button[Hidden]", 11)],
                layouts: &[(11, true)],
                expected: vec![],
            },
        ];

        for case in cases {
            let accessibility = a11y_json(case.accessibility);
            let scene = RemoteScene::new(move |step| match step {
                TestStep::Accessibility { selector: None } => {
                    serde_json::to_value(&accessibility).map_err(|e| e.to_string())
                }
                TestStep::Scene {
                    query: SceneQuery::Pick { selector, .. },
                } => Ok(case
                    .picks
                    .iter()
                    .find(|(want, _)| *want == selector)
                    .map_or(
                        serde_json::json!("none"),
                        |(_, id)| serde_json::json!({ "one": id }),
                    )),
                TestStep::Layout { selector } => {
                    let id: NodeId = selector.strip_prefix("view:").unwrap().parse().unwrap();
                    let hidden = case
                        .layouts
                        .iter()
                        .find(|(want, _)| *want == id)
                        .map(|(_, hidden)| *hidden)
                        .unwrap_or(false);
                    Ok(layout_json(id as f32, hidden))
                }
                other => panic!("unexpected scene query: {other:?}"),
            });
            assert_eq!(upstream_semantic_tree(&scene).unwrap(), case.expected);
        }
    }
}
