//! AppKit text-menu tracking, classification and item dispatch.
//!
//! macOS opens text context menus (`NSTextView::menuForEvent:`, NSH's
//! selectable-text `context_menu`) in a nested modal tracking loop
//! (`NSEventTrackingRunLoopMode`), which is part of `NSRunLoopCommonModes`, so
//! `DispatchQueue::main()` still drains while a menu is open (as long as the
//! menu itself was opened by AppKit event dispatch rather than from inside a
//! main-queue block). Installing `NSNotificationCenter` observers for
//! `NSMenuDidBeginTrackingNotification` and `NSMenuDidEndTrackingNotification`
//! lets the strict driver observe open text menus read-only and press items
//! through AppKit's menu action path.

use std::{cell::RefCell, ptr::NonNull, rc::Rc};

use block2::RcBlock;
use nsh_agent_actions::TextMenu;
use nsh_core::NodeId;
use nsh_platform_macos::{surface::Surface, view::NshView};
use objc2::{
    MainThreadMarker, Message, msg_send,
    rc::{Retained, Weak},
    runtime::{AnyObject, Bool, NSObjectProtocol, ProtocolObject, Sel},
    sel,
};
use objc2_app_kit::{
    NSApplication, NSEvent, NSEventType, NSMenu, NSMenuDidBeginTrackingNotification,
    NSMenuDidEndTrackingNotification, NSMenuItem, NSResponder, NSView, NSWindow,
};
use objc2_foundation::{NSNotification, NSNotificationCenter};

use crate::text_input_probe::{
    find_input_text, hit_test_window, pad_owner_view, surface_roots, text_selection,
};

/// A snapshot of one `NSMenuItem` relevant to `TextMenu` projection and press
/// resolution. Never stores item titles (arbitrary titles from third-party
/// services or OEM extensions must never enter the snapshot).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MenuItemInfo {
    pub(crate) separator: bool,
    pub(crate) hidden: bool,
    pub(crate) enabled: bool,
    pub(crate) selector: Option<String>,
}

/// The top-level popup `NSMenu` currently tracked by AppKit, captured weakly at
/// `NSMenuDidBeginTrackingNotification` so a missed end notification can never
/// keep AppKit objects alive.
struct TrackedMenu {
    menu: Weak<NSMenu>,
    window: Option<Weak<NSWindow>>,
    trigger_view: Option<Weak<NSView>>,
    from_pointer: bool,
}

/// A currently open `NSMenu` verified to be a text menu belonging to a
/// specific surface.
struct ActiveTextMenu {
    menu: Retained<NSMenu>,
    kind: &'static str,
    field: Option<NodeId>,
    masked: bool,
    responder: Option<Retained<NSResponder>>,
}

type ObserverToken = Retained<ProtocolObject<dyn NSObjectProtocol>>;

thread_local! {
    static MENU_OBSERVERS: RefCell<Option<Vec<ObserverToken>>> = const { RefCell::new(None) };
    static TRACKED_MENU: RefCell<Option<TrackedMenu>> = const { RefCell::new(None) };
}

/// Installs the process-wide main-thread `NSMenu` tracking observers once.
pub(crate) fn ensure_observers(_mtm: MainThreadMarker) {
    let _ = MENU_OBSERVERS.try_with(|slot| {
        if slot.borrow().is_some() {
            return;
        }
        let begin_block = RcBlock::new(|notification: NonNull<NSNotification>| {
            // SAFETY: AppKit passes a valid `NSNotification` pointer on the main thread.
            let notification = unsafe { notification.as_ref() };
            on_menu_begin(notification);
        });
        let end_block = RcBlock::new(|notification: NonNull<NSNotification>| {
            // SAFETY: AppKit passes a valid `NSNotification` pointer on the main thread.
            let notification = unsafe { notification.as_ref() };
            on_menu_end(notification);
        });
        let center = NSNotificationCenter::defaultCenter();
        // SAFETY: `NSMenuDidBeginTrackingNotification` and
        // `NSMenuDidEndTrackingNotification` are immutable AppKit constants, and
        // AppKit posts them on the main thread where these blocks run.
        let observers = unsafe {
            vec![
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSMenuDidBeginTrackingNotification),
                    None,
                    None,
                    &begin_block,
                ),
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSMenuDidEndTrackingNotification),
                    None,
                    None,
                    &end_block,
                ),
            ]
        };
        *slot.borrow_mut() = Some(observers);
    });
}

fn is_root_popup_menu(menu: &NSMenu, mtm: MainThreadMarker) -> bool {
    // Submenus (including File/Edit/Window under the main menu bar, and nested
    // submenus inside an open context menu) never replace the root popup menu.
    // SAFETY: `NSMenu::supermenu` is read on the main thread from a live menu.
    if unsafe { menu.supermenu() }.is_some() {
        return false;
    }
    let app = NSApplication::sharedApplication(mtm);
    !app.mainMenu().is_some_and(|main| &*main == menu)
}

fn on_menu_begin(notification: &NSNotification) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(object) = notification.object() else {
        return;
    };
    let Ok(menu) = object.downcast::<NSMenu>() else {
        return;
    };
    if !is_root_popup_menu(&menu, mtm) {
        return;
    }
    let app = NSApplication::sharedApplication(mtm);
    let current_event = app.currentEvent();
    let pointer_event = current_event
        .as_deref()
        .filter(|event| is_pointer_event(event));
    let (window, trigger_view, from_pointer) = if let Some(event) = pointer_event {
        let window = event.window(mtm);
        let hit = window
            .as_deref()
            .and_then(|win| hit_test_window(win, event.locationInWindow()));
        (window, hit, true)
    } else {
        let window = current_event
            .as_deref()
            .and_then(|event| event.window(mtm))
            .or_else(|| app.keyWindow());
        let responder_view = window
            .as_ref()
            .and_then(|win| win.firstResponder())
            .and_then(|responder| responder.downcast::<NSView>().ok());
        (window, responder_view, false)
    };
    let _ = TRACKED_MENU.try_with(|slot| {
        *slot.borrow_mut() = Some(TrackedMenu {
            menu: Weak::from(&*menu),
            window: window.as_deref().map(Weak::from),
            trigger_view: trigger_view.as_deref().map(Weak::from),
            from_pointer,
        });
    });
}

fn on_menu_end(notification: &NSNotification) {
    if MainThreadMarker::new().is_none() {
        return;
    }
    let Some(object) = notification.object() else {
        return;
    };
    let Ok(menu) = object.downcast::<NSMenu>() else {
        return;
    };
    clear_tracked_menu_if(&menu);
}

fn clear_tracked_menu_if(menu: &NSMenu) {
    let _ = TRACKED_MENU.try_with(|slot| {
        let clear = match slot.borrow().as_ref() {
            None => false,
            Some(tracked) => tracked
                .menu
                .load()
                .is_none_or(|open| std::ptr::eq(&*open, menu)),
        };
        if clear {
            *slot.borrow_mut() = None;
        }
    });
}

fn is_pointer_event(event: &NSEvent) -> bool {
    matches!(
        event.r#type(),
        NSEventType::LeftMouseDown
            | NSEventType::LeftMouseUp
            | NSEventType::RightMouseDown
            | NSEventType::RightMouseUp
            | NSEventType::OtherMouseDown
            | NSEventType::OtherMouseUp
    )
}

/// Maps an AppKit selector name to the fixed `TextMenu` item word.
/// Never reads menu item titles.
pub(crate) fn selector_word(selector: Option<&str>) -> &'static str {
    match selector {
        Some("cut:") => "cut",
        Some("copy:") => "copy",
        Some("paste:") => "paste",
        Some("pasteAsPlainText:") => "paste-as-plain-text",
        Some("selectAll:") => "select-all",
        _ => "other",
    }
}

/// Maps a pressable `TextMenu` word to its standard AppKit selector.
pub(crate) fn word_selector(word: &str) -> Option<Sel> {
    match word {
        "cut" => Some(sel!(cut:)),
        "copy" => Some(sel!(copy:)),
        "paste" => Some(sel!(paste:)),
        "select-all" => Some(sel!(selectAll:)),
        _ => None,
    }
}

/// Whether `selector` is one of AppKit's standard text-editing actions.
pub(crate) fn is_standard_text_action(selector: Option<&str>) -> bool {
    selector_word(selector) != "other"
}

/// Selectors that belong to NSH app popup/tray/window menus and never appear
/// in an AppKit `NSTextView` editing context menu.
pub(crate) fn is_app_popup_action(selector: Option<&str>) -> bool {
    matches!(
        selector,
        Some(
            "menuItemChosen:"
                | "nshMenuItemDisabled:"
                | "orderFrontStandardAboutPanel:"
                | "hide:"
                | "hideOtherApplications:"
                | "unhideAllApplications:"
                | "terminate:"
                | "performMiniaturize:"
                | "performZoom:"
                | "toggleFullScreen:"
                | "performClose:"
        )
    )
}

/// Classifies an input's text menu from its current selection range.
pub(crate) fn input_menu_kind(selection: Option<(u32, u32)>) -> &'static str {
    match selection {
        Some((start, end)) if start < end => TextMenu::SELECTION,
        _ => TextMenu::INSERTION,
    }
}

/// Builds a `TextMenu` from classified item metadata. Masked fields always
/// report no items; separators, hidden items and disabled items are omitted so
/// the snapshot never advertises a disabled action as pressable.
pub(crate) fn build_text_menu(
    kind: &'static str,
    field: Option<NodeId>,
    masked: bool,
    items: &[MenuItemInfo],
) -> TextMenu {
    let words = if masked {
        Vec::new()
    } else {
        items
            .iter()
            .filter(|item| !item.separator && !item.hidden && item.enabled)
            .map(|item| selector_word(item.selector.as_deref()).to_owned())
            .collect()
    };
    let mut values = Vec::with_capacity(words.len() + 2);
    values.push(kind.to_owned());
    values.push(field.map_or_else(String::new, |id| id.to_string()));
    values.extend(words);
    TextMenu::from_strings(&values).expect("kind and optional field id are always valid")
}

/// Resolves the index in `items` for a press on `word`, refusing non-pressable
/// words and absent or disabled items.
pub(crate) fn find_pressable_item_index(
    items: &[MenuItemInfo],
    word: &str,
) -> Result<usize, String> {
    if !TextMenu::pressable(word) {
        return Err(format!("`{word}` is not pressed"));
    }
    let mut disabled = false;
    for (index, item) in items.iter().enumerate() {
        if item.separator || item.hidden {
            continue;
        }
        if selector_word(item.selector.as_deref()) == word {
            if item.enabled {
                return Ok(index);
            }
            disabled = true;
        }
    }
    if disabled {
        Err(format!("`{word}` is disabled in the text menu"))
    } else {
        Err(format!("the text menu has no `{word}`"))
    }
}

fn menu_targets_surface_root(menu: &NSMenu, roots: &[NshView]) -> bool {
    for item in menu.itemArray().iter() {
        let Some(action) = item.action() else {
            continue;
        };
        if action != sel!(copy:) && action != sel!(selectAll:) {
            continue;
        }
        if let Some(target) = item.target() {
            let target_ptr = Retained::as_ptr(&target).cast::<NSView>();
            if roots
                .iter()
                .any(|root| std::ptr::eq(target_ptr, root.ns() as *const NSView))
            {
                return true;
            }
        }
    }
    false
}

fn menu_target_input_view(menu: &NSMenu, surface: &Rc<Surface>) -> Option<NshView> {
    for item in menu.itemArray().iter() {
        let Some(target) = item.target() else {
            continue;
        };
        if let Ok(view) = target.downcast::<NSView>()
            && let Some(owner) = pad_owner_view(surface, &view)
        {
            return Some(owner);
        }
    }
    None
}

fn menu_has_nsh_popup_items(menu: &NSMenu) -> bool {
    menu_has_nsh_popup_items_depth(menu, 0)
}

fn menu_has_nsh_popup_items_depth(menu: &NSMenu, depth: usize) -> bool {
    const MAX_DEPTH: usize = 32;
    if depth >= MAX_DEPTH {
        return false;
    }
    menu.itemArray().iter().any(|item| {
        let sel_name = item.action().and_then(|sel| sel.name().to_str().ok());
        is_app_popup_action(sel_name)
            || item
                .submenu()
                .is_some_and(|sub| menu_has_nsh_popup_items_depth(&sub, depth + 1))
    })
}

fn menu_has_standard_text_action(menu: &NSMenu) -> bool {
    menu.itemArray().iter().any(|item| {
        !item.isSeparatorItem()
            && !item.isHidden()
            && is_standard_text_action(item.action().map(Sel::name).and_then(|s| s.to_str().ok()))
    })
}

fn window_first_responder_input(surface: &Rc<Surface>, window: &NSWindow) -> Option<NshView> {
    let responder = window.firstResponder()?;
    let view = responder.downcast::<NSView>().ok()?;
    pad_owner_view(surface, &view)
}

fn resolve_tracked_menu(surface: &Rc<Surface>, mtm: MainThreadMarker) -> Option<ActiveTextMenu> {
    let (menu, tracked_window, trigger_view, from_pointer) = TRACKED_MENU
        .try_with(|slot| {
            let guard = slot.borrow();
            let tracked = guard.as_ref()?;
            let menu = tracked.menu.load()?;
            Some((
                menu,
                tracked.window.as_ref().and_then(Weak::load),
                tracked.trigger_view.as_ref().and_then(Weak::load),
                tracked.from_pointer,
            ))
        })
        .ok()
        .flatten()?;

    if !is_root_popup_menu(&menu, mtm) {
        return None;
    }

    let roots = surface_roots(surface);
    let surface_windows: Vec<Retained<NSWindow>> =
        roots.iter().filter_map(|root| root.ns().window()).collect();
    let owns_window = |win: &NSWindow| surface_windows.iter().any(|own| std::ptr::eq(&**own, win));

    if let Some(win) = &tracked_window
        && !owns_window(win)
    {
        return None;
    }

    // NSH's own selectable-text context menu targets the surface's root view
    // for `copy:` / `selectAll:`, proving this surface owns the menu even when
    // the app also appends `selectionMenu` items.
    if menu_targets_surface_root(&menu, &roots) {
        return Some(ActiveTextMenu {
            menu,
            kind: TextMenu::EDIT,
            field: None,
            masked: false,
            responder: None,
        });
    }

    // App popup menus (`Menu.popup`) and tray menus carry NSH popup/app-role
    // actions (possibly inside submenus) or lack standard text-editing actions.
    if menu_has_nsh_popup_items(&menu) || !menu_has_standard_text_action(&menu) {
        return None;
    }

    let input_view = if let Some(win) = &tracked_window {
        trigger_view
            .as_deref()
            .and_then(|trigger| pad_owner_view(surface, trigger))
            .or_else(|| {
                (!from_pointer)
                    .then(|| window_first_responder_input(surface, win))
                    .flatten()
            })
    } else if from_pointer {
        // Pointer-triggered menu without an owning window on this surface
        // (for example a status bar or foreign window click).
        None
    } else {
        // No tracked window: only claim the menu if its items explicitly target
        // an input view of this surface, or the active key window belongs to
        // this surface. Never scan arbitrary windows of this surface.
        menu_target_input_view(&menu, surface).or_else(|| {
            let key_win = NSApplication::sharedApplication(mtm).keyWindow()?;
            owns_window(&key_win)
                .then(|| window_first_responder_input(surface, &key_win))
                .flatten()
        })
    }?;

    let input = input_view.input()?;
    let masked = input.masked_len().is_some();
    let text = find_input_text(&input_view, &input);
    let selection = text.as_deref().and_then(text_selection);
    let responder = text.map(|t| {
        let view: Retained<NSView> = Retained::into_super(t);
        Retained::into_super(view)
    });
    Some(ActiveTextMenu {
        menu,
        kind: input_menu_kind(selection),
        field: Some(input_view.id()),
        masked,
        responder,
    })
}

fn validate_item_against_responder(responder: &NSResponder, item: &NSMenuItem) -> bool {
    let Some(action) = item.action() else {
        return item.isEnabled();
    };
    let mut current: Option<Retained<NSResponder>> = Some(responder.retain());
    while let Some(candidate) = current {
        if candidate.respondsToSelector(action) {
            // AppKit's `NSMenuValidation` checks `validateMenuItem:` before
            // `validateUserInterfaceItem:`.
            if candidate.respondsToSelector(sel!(validateMenuItem:)) {
                // SAFETY: Checked `respondsToSelector(sel!(validateMenuItem:))` on
                // the main thread; Cocoa's `NSMenuValidation` informal protocol
                // defines `-(BOOL)validateMenuItem:(NSMenuItem *)`, matching the
                // `BOOL(id)` ABI (`Bool` return, `&NSMenuItem` parameter).
                let valid: Bool = unsafe { msg_send![&*candidate, validateMenuItem: item] };
                return valid.as_bool();
            }
            if candidate.respondsToSelector(sel!(validateUserInterfaceItem:)) {
                // SAFETY: Checked `respondsToSelector(sel!(validateUserInterfaceItem:))`
                // on the main thread; Cocoa's `NSUserInterfaceValidations` defines
                // `-(BOOL)validateUserInterfaceItem:(id<NSValidatedUserInterfaceItem>)`,
                // matching the `BOOL(id)` ABI (`Bool` return, `&NSMenuItem` parameter).
                let valid: Bool =
                    unsafe { msg_send![&*candidate, validateUserInterfaceItem: item] };
                return valid.as_bool();
            }
            return true;
        }
        // SAFETY: walking the responder chain on the main thread.
        current = unsafe { candidate.nextResponder() };
    }
    false
}

fn read_menu_items(active: &ActiveTextMenu, mtm: MainThreadMarker) -> Vec<MenuItemInfo> {
    let autoenables = active.menu.autoenablesItems();
    let app = NSApplication::sharedApplication(mtm);
    let no_key_window = app.keyWindow().is_none();

    active
        .menu
        .itemArray()
        .iter()
        .map(|item| {
            let separator = item.isSeparatorItem();
            let hidden = item.isHidden();
            let selector = item
                .action()
                .and_then(|sel| sel.name().to_str().ok())
                .map(str::to_owned);
            let enabled = if separator || hidden {
                false
            } else if autoenables
                && no_key_window
                && item.target().is_none()
                && let Some(responder) = &active.responder
            {
                // When macOS runs the app in a background test session without
                // a key window, AppKit cannot resolve a target for nil-targeted
                // actions during its own validation pass. Validate read-only
                // against the owning editor's responder chain without mutating
                // the open `NSMenu`.
                validate_item_against_responder(responder, &item)
            } else {
                item.isEnabled()
            };
            MenuItemInfo {
                separator,
                hidden,
                enabled,
                selector,
            }
        })
        .collect()
}

/// Reads the open text menu of `surface`, if any.
pub(crate) fn current_text_menu(surface: &Rc<Surface>, mtm: MainThreadMarker) -> Option<TextMenu> {
    ensure_observers(mtm);
    let active = resolve_tracked_menu(surface, mtm)?;
    let items = read_menu_items(&active, mtm);
    Some(build_text_menu(
        active.kind,
        active.field,
        active.masked,
        &items,
    ))
}

/// Invokes `word` on the currently open tracked text menu of `surface` through
/// AppKit's menu path and closes the menu.
pub(crate) fn press_text_menu_item(
    surface: &Rc<Surface>,
    mtm: MainThreadMarker,
    word: &str,
) -> Result<(), String> {
    ensure_observers(mtm);
    let Some(expected_selector) = word_selector(word) else {
        return Err(format!("`{word}` is not pressed"));
    };
    let active =
        resolve_tracked_menu(surface, mtm).ok_or_else(|| "no text menu shows".to_owned())?;
    if active.masked && matches!(word, "cut" | "copy") {
        return Err(format!(
            "the field is masked: `{word}` would give its text away"
        ));
    }
    let items = read_menu_items(&active, mtm);
    let index = find_pressable_item_index(&items, word)?;
    let item = active
        .menu
        .itemAtIndex(index as isize)
        .ok_or_else(|| format!("the text menu has no `{word}`"))?;
    if item.action() != Some(expected_selector) {
        return Err(format!("the text menu changed before pressing `{word}`"));
    }

    let app = NSApplication::sharedApplication(mtm);
    if item.target().is_none()
        && app.keyWindow().is_none()
        && let Some(responder) = &active.responder
    {
        // Background test sessions without a key window cannot resolve a
        // nil-targeted menu action via `NSApp.sendAction:to:nil:from:`; deliver
        // the menu item directly to the owning editor's responder chain, as
        // `nsh_platform_macos::synth::key_equivalent` does.
        let sender: &AnyObject = item.as_ref();
        // SAFETY: `expected_selector` is the item's own validated AppKit action
        // and `item` is its sender.
        let performed = unsafe { responder.tryToPerform_with(expected_selector, Some(sender)) };
        if !performed {
            return Err(format!("the text menu did not take `{word}`"));
        }
    } else {
        active.menu.performActionForItemAtIndex(index as isize);
    }

    active.menu.cancelTrackingWithoutAnimation();
    clear_tracked_menu_if(&active.menu);
    Ok(())
}

/// Closes an open tracked text menu of `surface`, if one is tracking.
pub(crate) fn close_text_menu(surface: &Rc<Surface>, mtm: MainThreadMarker) -> Result<(), String> {
    ensure_observers(mtm);
    let active =
        resolve_tracked_menu(surface, mtm).ok_or_else(|| "no text menu shows".to_owned())?;
    active.menu.cancelTrackingWithoutAnimation();
    clear_tracked_menu_if(&active.menu);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(selector: Option<&str>, enabled: bool) -> MenuItemInfo {
        MenuItemInfo {
            separator: false,
            hidden: false,
            enabled,
            selector: selector.map(str::to_owned),
        }
    }

    fn separator() -> MenuItemInfo {
        MenuItemInfo {
            separator: true,
            hidden: false,
            enabled: false,
            selector: None,
        }
    }

    fn hidden(selector: Option<&str>) -> MenuItemInfo {
        MenuItemInfo {
            separator: false,
            hidden: true,
            enabled: true,
            selector: selector.map(str::to_owned),
        }
    }

    #[test]
    fn selector_mapping_covers_standard_edit_actions_and_never_leaks_unknowns() {
        assert_eq!(selector_word(Some("cut:")), "cut");
        assert_eq!(selector_word(Some("copy:")), "copy");
        assert_eq!(selector_word(Some("paste:")), "paste");
        assert_eq!(
            selector_word(Some("pasteAsPlainText:")),
            "paste-as-plain-text"
        );
        assert_eq!(selector_word(Some("selectAll:")), "select-all");
        assert_eq!(selector_word(Some("nshLookUp:")), "other");
        assert_eq!(selector_word(Some("_rvLookup:")), "other");
        assert_eq!(selector_word(Some("startSpeaking:")), "other");
        assert_eq!(selector_word(None), "other");

        assert!(is_standard_text_action(Some("cut:")));
        assert!(is_standard_text_action(Some("copy:")));
        assert!(is_standard_text_action(Some("paste:")));
        assert!(is_standard_text_action(Some("pasteAsPlainText:")));
        assert!(is_standard_text_action(Some("selectAll:")));
        assert!(!is_standard_text_action(Some("menuItemChosen:")));
        assert!(!is_standard_text_action(None));
    }

    #[test]
    fn app_popup_actions_distinguish_app_menus_from_text_menus() {
        assert!(is_app_popup_action(Some("menuItemChosen:")));
        assert!(is_app_popup_action(Some("nshMenuItemDisabled:")));
        assert!(is_app_popup_action(Some("terminate:")));
        assert!(is_app_popup_action(Some("performClose:")));
        assert!(!is_app_popup_action(Some("cut:")));
        assert!(!is_app_popup_action(Some("copy:")));
        assert!(!is_app_popup_action(Some("paste:")));
        assert!(!is_app_popup_action(Some("selectAll:")));
        assert!(!is_app_popup_action(None));
    }

    #[test]
    fn word_selector_only_accepts_pressable_in_app_items() {
        assert_eq!(word_selector("cut"), Some(sel!(cut:)));
        assert_eq!(word_selector("copy"), Some(sel!(copy:)));
        assert_eq!(word_selector("paste"), Some(sel!(paste:)));
        assert_eq!(word_selector("select-all"), Some(sel!(selectAll:)));
        assert_eq!(word_selector("paste-as-plain-text"), None);
        assert_eq!(word_selector("share"), None);
        assert_eq!(word_selector("other"), None);
        assert_eq!(word_selector(""), None);
    }

    #[test]
    fn input_menu_kind_distinguishes_selection_from_insertion() {
        assert_eq!(input_menu_kind(Some((0, 5))), TextMenu::SELECTION);
        assert_eq!(input_menu_kind(Some((2, 3))), TextMenu::SELECTION);
        assert_eq!(input_menu_kind(Some((3, 3))), TextMenu::INSERTION);
        assert_eq!(input_menu_kind(Some((0, 0))), TextMenu::INSERTION);
        assert_eq!(input_menu_kind(None), TextMenu::INSERTION);
    }

    #[test]
    fn build_text_menu_filters_separators_hidden_and_disabled_items() {
        let items = vec![
            item(Some("cut:"), false),
            item(Some("copy:"), false),
            item(Some("paste:"), true),
            separator(),
            hidden(Some("selectAll:")),
            item(Some("selectAll:"), true),
            item(None, true),
        ];
        let menu = build_text_menu(TextMenu::INSERTION, Some(7), false, &items);
        assert_eq!(menu.kind, TextMenu::INSERTION);
        assert_eq!(menu.field, Some(7));
        assert_eq!(menu.items, vec!["paste", "select-all", "other"]);
    }

    #[test]
    fn build_text_menu_omits_all_items_for_masked_fields() {
        let items = vec![
            item(Some("cut:"), true),
            item(Some("copy:"), true),
            item(Some("paste:"), true),
            item(Some("selectAll:"), true),
        ];
        let menu = build_text_menu(TextMenu::SELECTION, Some(9), true, &items);
        assert_eq!(menu.kind, TextMenu::SELECTION);
        assert_eq!(menu.field, Some(9));
        assert!(menu.items.is_empty());
    }

    #[test]
    fn find_pressable_item_index_finds_enabled_and_refuses_disabled_missing_or_unpressable() {
        let items = vec![
            item(Some("cut:"), false),
            separator(),
            hidden(Some("copy:")),
            item(Some("copy:"), true),
            item(Some("pasteAsPlainText:"), true),
            item(Some("selectAll:"), true),
        ];
        assert_eq!(find_pressable_item_index(&items, "copy"), Ok(3));
        assert_eq!(find_pressable_item_index(&items, "select-all"), Ok(5));
        assert!(
            find_pressable_item_index(&items, "cut")
                .unwrap_err()
                .contains("disabled")
        );
        assert!(
            find_pressable_item_index(&items, "paste")
                .unwrap_err()
                .contains("has no `paste`")
        );
        assert!(
            find_pressable_item_index(&items, "other")
                .unwrap_err()
                .contains("is not pressed")
        );
        assert!(
            find_pressable_item_index(&items, "paste-as-plain-text")
                .unwrap_err()
                .contains("is not pressed")
        );
    }
}
