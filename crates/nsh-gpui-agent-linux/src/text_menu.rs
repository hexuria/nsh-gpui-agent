//! GTK text-menu scanning, classification and fixed-action dispatch.
//!
//! GMenu rows are action links, so titles are never read: only action names
//! enter this module, and snapshots receive the fixed words `cut`, `copy`,
//! `paste`, `select-all` or `other`. Scanning and activation run entirely on
//! the GTK main thread inside one `DevSurface::on_main` hop.

use nsh_agent_actions::TextMenu;
use nsh_core::NodeId;
use nsh_platform_linux::{
    dev::DevSurfaceView,
    gtk4::{self as gtk, gio, glib, prelude::*},
};

use crate::text_input_probe::Editor;

const MAX_MENU_DEPTH: usize = 32;

/// One visible model row, reduced to its action name. Sections are flattened
/// and never become rows; submenus are visible rows but their contents are not.
#[derive(Debug, Clone, PartialEq, Eq)]
struct MenuEntry {
    action: Option<String>,
}

#[derive(Clone, Copy)]
struct InputMenuState {
    selected: bool,
    editable: bool,
    has_text: bool,
    clipboard_text: bool,
    insert_emoji: bool,
}

struct ActiveTextMenu {
    popover: gtk::PopoverMenu,
    target: gtk::Widget,
    kind: &'static str,
    field: Option<NodeId>,
    masked: bool,
    entries: Vec<MenuEntry>,
    input: Option<InputMenuState>,
}

/// Reads the visible text menu of this surface, when exactly one credible one
/// is open. Ambiguity and uncertain ownership fail closed as no menu.
pub(crate) fn current_text_menu(
    surface: &DevSurfaceView<'_>,
    input_ids: &[NodeId],
) -> Option<TextMenu> {
    let active = resolve_text_menu(surface, input_ids)?;
    let items = match active.input {
        Some(state) => input_items(&active.entries, state, active.masked),
        None => edit_items(&active.entries),
    };
    TextMenu::new(active.kind, active.field, items)
}

/// Activates the fixed action behind `word` on the resolved owner, as choosing
/// its GMenu row would, then closes the popover.
pub(crate) fn press_text_menu_item(
    surface: &DevSurfaceView<'_>,
    input_ids: &[NodeId],
    word: &str,
) -> Result<(), String> {
    let Some(action) = fixed_action(word) else {
        return Err(format!("`{word}` is not pressed"));
    };
    let active =
        resolve_text_menu(surface, input_ids).ok_or_else(|| "no text menu shows".to_owned())?;
    if active.masked && matches!(word, "cut" | "copy") {
        return Err(format!(
            "the field is masked: `{word}` would give its text away"
        ));
    }
    match fixed_item_state(&active, action) {
        FixedItemState::Missing => return Err(format!("the text menu has no `{word}`")),
        FixedItemState::Disabled => return Err(format!("`{word}` is disabled in the text menu")),
        FixedItemState::Enabled => {}
    }
    active
        .target
        .activate_action(action, None)
        .map_err(|_| format!("the text menu did not take `{word}`"))?;
    active.popover.popdown();
    Ok(())
}

/// Closes the surface's credible text menu without choosing an item.
pub(crate) fn close_text_menu(
    surface: &DevSurfaceView<'_>,
    input_ids: &[NodeId],
) -> Result<(), String> {
    let active =
        resolve_text_menu(surface, input_ids).ok_or_else(|| "no text menu shows".to_owned())?;
    active.popover.popdown();
    Ok(())
}

fn resolve_text_menu(surface: &DevSurfaceView<'_>, input_ids: &[NodeId]) -> Option<ActiveTextMenu> {
    let input_widgets = input_widgets(surface, input_ids);
    let mut popovers = Vec::new();
    for root in scan_roots(surface) {
        collect_popover_menus(&root, &mut popovers);
    }
    let mut menus = popovers
        .iter()
        .filter_map(|popover| classify_popover(popover, &input_widgets));
    let menu = menus.next()?;
    if menus.next().is_some() {
        return None;
    }
    Some(menu)
}

fn scan_roots(surface: &DevSurfaceView<'_>) -> Vec<gtk::Widget> {
    let mut roots = vec![surface.root()];
    for id in surface.app_windows() {
        if let Some(widget) = surface.widget(id)
            && !roots.iter().any(|root| root == &widget)
        {
            roots.push(widget);
        }
    }
    roots
}

fn collect_popover_menus(widget: &gtk::Widget, out: &mut Vec<gtk::PopoverMenu>) {
    if let Some(popover) = widget.downcast_ref::<gtk::PopoverMenu>()
        && popover.is_visible()
        && !out.iter().any(|seen| seen == popover)
    {
        out.push(popover.clone());
    }
    let mut child = widget.first_child();
    while let Some(now) = child {
        collect_popover_menus(&now, out);
        child = now.next_sibling();
    }
}

fn input_widgets(surface: &DevSurfaceView<'_>, ids: &[NodeId]) -> Vec<(NodeId, gtk::Widget)> {
    let mut out: Vec<(NodeId, gtk::Widget)> = Vec::new();
    for id in ids {
        if out.iter().any(|(seen, _)| seen == id) {
            continue;
        }
        if let Some(widget) = surface.widget(*id) {
            out.push((*id, widget));
        }
    }
    out
}

fn classify_popover(
    popover: &gtk::PopoverMenu,
    input_widgets: &[(NodeId, gtk::Widget)],
) -> Option<ActiveTextMenu> {
    let model = popover.menu_model()?;
    if model_has_nshpopup_action(&model) {
        return None;
    }
    let entries = flatten_menu_model(&model);

    if let Some(editor) = editor_ancestor(popover.upcast_ref()) {
        if !entries.iter().any(|entry| {
            entry
                .action
                .as_deref()
                .is_some_and(|action| fixed_word(action).is_some())
        }) {
            return None;
        }
        let field = input_owner(&editor, input_widgets)?;
        let state = input_state(&editor);
        return Some(ActiveTextMenu {
            popover: popover.clone(),
            target: editor.widget(),
            kind: if state.selected {
                TextMenu::SELECTION
            } else {
                TextMenu::INSERTION
            },
            field: Some(field),
            masked: editor.masked(),
            entries,
            input: Some(state),
        });
    }

    if !credible_edit_entries(&entries) {
        return None;
    }
    let target = popover.parent()?;
    Some(ActiveTextMenu {
        popover: popover.clone(),
        target,
        kind: TextMenu::EDIT,
        field: None,
        masked: false,
        entries,
        input: None,
    })
}

fn editor_ancestor(popover: &gtk::Widget) -> Option<Editor> {
    let mut at = popover.parent();
    while let Some(widget) = at {
        if let Some(editor) = Editor::direct(&widget) {
            return Some(editor);
        }
        at = widget.parent();
    }
    None
}

fn input_owner(editor: &Editor, inputs: &[(NodeId, gtk::Widget)]) -> Option<NodeId> {
    let mut at = Some(editor.widget());
    while let Some(widget) = at {
        let matches: Vec<NodeId> = inputs
            .iter()
            .filter(|(_, candidate)| candidate == &widget)
            .map(|(id, _)| *id)
            .collect();
        if matches.len() == 1 {
            return Some(matches[0]);
        }
        if matches.len() > 1 {
            return None;
        }
        at = widget.parent();
    }
    None
}

fn input_state(editor: &Editor) -> InputMenuState {
    let (start, end) = editor.selection_chars();
    InputMenuState {
        selected: start < end,
        editable: editor.editable(),
        has_text: editor.has_text(),
        clipboard_text: editor
            .widget()
            .clipboard()
            .formats()
            .contains_type(glib::Type::STRING),
        insert_emoji: editor.insert_emoji_enabled(),
    }
}

fn flatten_menu_model(model: &gio::MenuModel) -> Vec<MenuEntry> {
    let mut out = Vec::new();
    flatten_menu_model_depth(model, 0, &mut out);
    out
}

fn flatten_menu_model_depth(model: &gio::MenuModel, depth: usize, out: &mut Vec<MenuEntry>) {
    if depth >= MAX_MENU_DEPTH {
        return;
    }
    for index in 0..model.n_items() {
        if let Some(section) = model.item_link(index, gio::MENU_LINK_SECTION) {
            flatten_menu_model_depth(&section, depth + 1, out);
            continue;
        }
        let action = menu_action(model, index);
        out.push(MenuEntry { action });
    }
}

fn menu_string_attribute(model: &gio::MenuModel, index: i32, attribute: &str) -> Option<String> {
    model
        .item_attribute_value(index, attribute, Some(glib::VariantTy::STRING))
        .and_then(|value| value.str().map(str::to_owned))
}

fn menu_action(model: &gio::MenuModel, index: i32) -> Option<String> {
    menu_string_attribute(model, index, gio::MENU_ATTRIBUTE_ACTION)
}

fn model_has_nshpopup_action(model: &gio::MenuModel) -> bool {
    model_has_nshpopup_action_depth(model, 0)
}

fn model_has_nshpopup_action_depth(model: &gio::MenuModel, depth: usize) -> bool {
    if depth >= MAX_MENU_DEPTH {
        return false;
    }
    for index in 0..model.n_items() {
        let action = menu_action(model, index);
        let submenu_action = menu_string_attribute(model, index, "submenu-action");
        if action.as_deref().is_some_and(is_nshpopup_action)
            || submenu_action.as_deref().is_some_and(is_nshpopup_action)
        {
            return true;
        }
        for link in [gio::MENU_LINK_SECTION, gio::MENU_LINK_SUBMENU] {
            if let Some(child) = model.item_link(index, link)
                && model_has_nshpopup_action_depth(&child, depth + 1)
            {
                return true;
            }
        }
    }
    false
}

fn fixed_word(action: &str) -> Option<&'static str> {
    match action {
        "clipboard.cut" => Some("cut"),
        "clipboard.copy" => Some("copy"),
        "clipboard.paste" => Some("paste"),
        "selection.select-all" => Some("select-all"),
        _ => None,
    }
}

fn fixed_action(word: &str) -> Option<&'static str> {
    match word {
        "cut" => Some("clipboard.cut"),
        "copy" => Some("clipboard.copy"),
        "paste" => Some("clipboard.paste"),
        "select-all" => Some("selection.select-all"),
        _ => None,
    }
}

fn projected_word(action: Option<&str>) -> &'static str {
    action.and_then(fixed_word).unwrap_or("other")
}

fn is_nshpopup_action(action: &str) -> bool {
    action == "nshpopup" || action.starts_with("nshpopup.")
}

fn is_selection_menu_item(action: &str) -> bool {
    action
        .strip_prefix("selection-menu.item-")
        .is_some_and(|index| !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()))
}

fn input_fixed_enabled(action: &str, state: InputMenuState) -> bool {
    match action {
        "clipboard.cut" => state.selected && state.editable,
        "clipboard.copy" => state.selected,
        "clipboard.paste" => state.editable && state.clipboard_text,
        "selection.select-all" => state.has_text,
        _ => false,
    }
}

fn input_items(entries: &[MenuEntry], state: InputMenuState, masked: bool) -> Vec<String> {
    if masked {
        return Vec::new();
    }
    entries
        .iter()
        .filter_map(|entry| {
            let action = entry.action.as_deref();
            if let Some(action) = action
                && fixed_word(action).is_some()
            {
                return input_fixed_enabled(action, state)
                    .then(|| fixed_word(action).expect("checked above").to_owned());
            }
            if action == Some("misc.insert-emoji") && !state.insert_emoji {
                return None;
            }
            Some(projected_word(action).to_owned())
        })
        .collect()
}

fn edit_items(entries: &[MenuEntry]) -> Vec<String> {
    entries
        .iter()
        .map(|entry| projected_word(entry.action.as_deref()).to_owned())
        .collect()
}

fn credible_edit_entries(entries: &[MenuEntry]) -> bool {
    let mut fixed = false;
    entries.iter().all(|entry| {
        let Some(action) = entry.action.as_deref() else {
            return false;
        };
        if matches!(action, "clipboard.copy" | "selection.select-all") {
            fixed = true;
            true
        } else {
            is_selection_menu_item(action)
        }
    }) && fixed
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FixedItemState {
    Missing,
    Disabled,
    Enabled,
}

fn fixed_item_state(active: &ActiveTextMenu, action: &str) -> FixedItemState {
    if !active
        .entries
        .iter()
        .any(|entry| entry.action.as_deref() == Some(action))
    {
        return FixedItemState::Missing;
    }
    match active.input {
        Some(state) => {
            if input_fixed_enabled(action, state) {
                FixedItemState::Enabled
            } else {
                FixedItemState::Disabled
            }
        }
        // NSH's selectable-text menu omits Copy when there is no selection;
        // Select All's presence is sufficient on the target.
        None => FixedItemState::Enabled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(action: Option<&str>) -> MenuEntry {
        MenuEntry {
            action: action.map(str::to_owned),
        }
    }

    fn entries(actions: &[&str]) -> Vec<MenuEntry> {
        actions.iter().map(|action| entry(Some(action))).collect()
    }

    fn state(
        selected: bool,
        editable: bool,
        has_text: bool,
        clipboard_text: bool,
    ) -> InputMenuState {
        InputMenuState {
            selected,
            editable,
            has_text,
            clipboard_text,
            insert_emoji: true,
        }
    }

    #[test]
    fn action_projection_uses_fixed_words_and_never_unknown_names() {
        assert_eq!(fixed_word("clipboard.cut"), Some("cut"));
        assert_eq!(fixed_word("clipboard.copy"), Some("copy"));
        assert_eq!(fixed_word("clipboard.paste"), Some("paste"));
        assert_eq!(fixed_word("selection.select-all"), Some("select-all"));
        assert_eq!(fixed_word("selection.delete"), None);
        assert_eq!(projected_word(Some("selection.delete")), "other");
        assert_eq!(projected_word(Some("vendor.anything")), "other");
        assert_eq!(projected_word(None), "other");

        assert_eq!(fixed_action("cut"), Some("clipboard.cut"));
        assert_eq!(fixed_action("copy"), Some("clipboard.copy"));
        assert_eq!(fixed_action("paste"), Some("clipboard.paste"));
        assert_eq!(fixed_action("select-all"), Some("selection.select-all"));
        assert_eq!(fixed_action("other"), None);
    }

    #[test]
    fn menu_model_flattening_reads_section_actions_in_order_without_submenus() {
        let menu = gio::Menu::new();
        let first = gio::Menu::new();
        first.append(Some("a"), Some("clipboard.cut"));
        let nested = gio::Menu::new();
        nested.append(Some("b"), Some("clipboard.copy"));
        first.append_section(None, &nested);
        menu.append_section(None, &first);
        menu.append(Some("c"), Some("selection.select-all"));
        let submenu = gio::Menu::new();
        submenu.append(Some("d"), Some("selection-menu.item-2"));
        menu.append_submenu(Some("more"), &submenu);

        let flattened = flatten_menu_model(menu.upcast_ref());
        assert_eq!(
            flattened,
            vec![
                entry(Some("clipboard.cut")),
                entry(Some("clipboard.copy")),
                entry(Some("selection.select-all")),
                entry(None),
            ]
        );
    }

    #[test]
    fn nshpopup_actions_are_found_through_sections_and_submenus() {
        let menu = gio::Menu::new();
        let section = gio::Menu::new();
        let submenu = gio::Menu::new();
        submenu.append(Some("item"), Some("nshpopup.item-3"));
        section.append_submenu(Some("more"), &submenu);
        menu.append_section(None, &section);
        assert!(model_has_nshpopup_action(menu.upcast_ref()));
        assert!(is_nshpopup_action("nshpopup.item-0"));
        assert!(is_nshpopup_action("nshpopup"));
        assert!(!is_nshpopup_action("popup.item"));
    }

    #[test]
    fn nshpopup_submenu_actions_are_found() {
        let menu = gio::Menu::new();
        let submenu = gio::Menu::new();
        let item = gio::MenuItem::new_submenu(Some("more"), &submenu);
        item.set_attribute_value("submenu-action", Some(&"nshpopup.submenu-1".to_variant()));
        menu.append_item(&item);
        assert!(model_has_nshpopup_action(menu.upcast_ref()));
    }

    #[test]
    fn selection_menu_item_names_are_strictly_recognized() {
        assert!(is_selection_menu_item("selection-menu.item-0"));
        assert!(is_selection_menu_item("selection-menu.item-012"));
        assert!(!is_selection_menu_item("selection-menu.item-"));
        assert!(!is_selection_menu_item("selection-menu.item-1x"));
        assert!(!is_selection_menu_item("selection-menu.other-1"));
    }

    #[test]
    fn edit_menu_credibility_accepts_only_selectable_text_actions() {
        assert!(credible_edit_entries(&entries(&[
            "clipboard.copy",
            "selection.select-all",
            "selection-menu.item-0",
        ])));
        assert!(credible_edit_entries(&entries(&["selection.select-all"])));
        assert!(!credible_edit_entries(&entries(&["selection-menu.item-0"])));
        assert!(!credible_edit_entries(&entries(&["clipboard.cut"])));
        assert!(!credible_edit_entries(&entries(&[
            "clipboard.copy",
            "vendor.action",
        ])));
        assert!(!credible_edit_entries(&[entry(None)]));
        assert!(!credible_edit_entries(&[]));
    }

    #[test]
    fn fixed_input_items_follow_selection_editable_text_and_clipboard_state() {
        let all = entries(&[
            "clipboard.cut",
            "clipboard.copy",
            "clipboard.paste",
            "selection.select-all",
        ]);
        assert_eq!(
            input_items(&all, state(true, true, true, true), false),
            vec!["cut", "copy", "paste", "select-all"]
        );
        assert_eq!(
            input_items(&all, state(false, true, true, true), false),
            vec!["paste", "select-all"]
        );
        assert_eq!(
            input_items(&all, state(true, false, true, true), false),
            vec!["copy", "select-all"]
        );
        assert_eq!(
            input_items(&all, state(true, true, false, false), false),
            vec!["cut", "copy"]
        );
    }

    #[test]
    fn masked_inputs_expose_no_items() {
        let all = entries(&[
            "clipboard.cut",
            "clipboard.copy",
            "clipboard.paste",
            "selection.select-all",
        ]);
        assert!(input_items(&all, state(true, true, true, true), true).is_empty());
    }

    #[test]
    fn nonstandard_input_actions_project_other_and_hidden_emoji_is_omitted() {
        let mut input = entries(&[
            "selection.select-all",
            "selection.delete",
            "misc.insert-emoji",
        ]);
        input.push(entry(None));
        assert_eq!(
            input_items(&input, state(false, true, true, false), false),
            vec!["select-all", "other", "other", "other"]
        );
        let mut no_emoji = state(false, true, true, false);
        no_emoji.insert_emoji = false;
        assert_eq!(
            input_items(&input, no_emoji, false),
            vec!["select-all", "other", "other"]
        );
    }
}
