//! Main-thread AppKit probes for text inputs, surface views and the pasteboard.

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use nsh_core::NodeId;
use nsh_platform_macos::{
    surface::Surface,
    text_input::{self, InputState},
    view::{NshView, superview},
    window,
};
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{
    NSApplication, NSPasteboard, NSPasteboardTypeString, NSScrollView, NSText, NSTextField,
    NSTextView, NSView, NSWindow,
};
use objc2_foundation::{NSNotFound, NSPoint, NSString};

/// Reads the current pasteboard generation (`NSPasteboard.changeCount`).
pub(crate) fn clipboard_generation(_mtm: MainThreadMarker) -> Option<u64> {
    Some(NSPasteboard::generalPasteboard().changeCount() as u64)
}

/// Compares the system pasteboard's plain text against `text` without ever
/// returning pasteboard contents to the caller.
pub(crate) fn clipboard_text_is(_mtm: MainThreadMarker, text: &str) -> Option<bool> {
    let board = NSPasteboard::generalPasteboard();
    // SAFETY: `NSPasteboardTypeString` is an immutable AppKit constant.
    let current = board.stringForType(unsafe { NSPasteboardTypeString });
    let expected = NSString::from_str(text);
    Some(current.is_some_and(|value| *value == *expected))
}

/// Converts an AppKit `NSRange` (`location`, `length`) against `text_len`
/// UTF-16 code units into `(start, end)` with `start <= end`.
pub(crate) fn clamp_selection(
    location: usize,
    length: usize,
    text_len: usize,
) -> Option<(u32, u32)> {
    if location == NSNotFound as usize {
        return None;
    }
    let end = location.checked_add(length)?;
    if end > text_len {
        return None;
    }
    Some((u32::try_from(location).ok()?, u32::try_from(end).ok()?))
}

/// Returns the main root view plus every secondary window root of `surface`.
pub(crate) fn surface_roots(surface: &Rc<Surface>) -> Vec<NshView> {
    let mut roots = vec![surface.root()];
    if let Some(mtm) = MainThreadMarker::new() {
        for window in NSApplication::sharedApplication(mtm).windows().iter() {
            if let Some(root) = window::root_in(surface, &window)
                && root.id() != nsh_core::ROOT_ID
            {
                roots.push(root);
            }
        }
    }
    roots
}

/// The logical child views nearest below `view`, walked through AppKit
/// containers. The kit keeps `NshView::child_views` crate-private; this
/// preserves the development tool's read without mutating the view tree.
pub(crate) fn child_views(view: &NshView) -> Vec<NshView> {
    fn nearest(ns: &NSView, out: &mut Vec<NshView>) {
        for child in ns.subviews().iter() {
            if let Some(view) = NshView::from_ns(&child) {
                out.push(view);
            } else {
                nearest(&child, out);
            }
        }
    }
    let mut out = Vec::new();
    nearest(view.ns(), &mut out);
    out
}

/// The nearest logical parent view above `view`, through host containers.
pub(crate) fn parent_view(view: &NshView) -> Option<NshView> {
    let mut current = superview(view.ns());
    while let Some(native) = current {
        if let Some(parent) = NshView::from_ns(&native) {
            return Some(parent);
        }
        current = superview(&native);
    }
    None
}

/// Hit-tests `window` at `window_point` in window coordinates.
pub(crate) fn hit_test_window(
    window: &NSWindow,
    window_point: NSPoint,
) -> Option<Retained<NSView>> {
    let content = window.contentView()?;
    let point = match superview(&content) {
        Some(parent) => parent.convertPoint_fromView(window_point, None),
        None => window_point,
    };
    content.hitTest(point)
}

/// Returns the input `NshView` on `surface` whose native pad owns `candidate`.
pub(crate) fn pad_owner_view(surface: &Rc<Surface>, candidate: &NSView) -> Option<NshView> {
    surface_roots(surface)
        .into_iter()
        .find_map(|root| find_pad_owner_view(&root, candidate))
}

fn find_pad_owner_view(root: &NshView, candidate: &NSView) -> Option<NshView> {
    if root
        .input()
        .is_some_and(|input| text_input::pad_owns(&input, candidate))
    {
        return Some(root.clone());
    }
    for child in child_views(root) {
        if let Some(found) = find_pad_owner_view(&child, candidate) {
            return Some(found);
        }
    }
    None
}

/// Reads the UTF-16 selection ranges of every requested input `NodeId` on
/// `surface` in a single main-thread tree walk.
pub(crate) fn input_selections(
    surface: &Rc<Surface>,
    ids: &[NodeId],
) -> HashMap<NodeId, (u32, u32)> {
    let wanted: HashSet<NodeId> = ids.iter().copied().collect();
    let mut out = HashMap::new();
    if wanted.is_empty() {
        return out;
    }
    for root in &surface_roots(surface) {
        collect_selections(root, &wanted, &mut out);
    }
    out
}

fn collect_selections(
    view: &NshView,
    wanted: &HashSet<NodeId>,
    out: &mut HashMap<NodeId, (u32, u32)>,
) {
    let id = view.id();
    if wanted.contains(&id)
        && let Some(input) = view.input()
        && let Some(text) = find_input_text(view, &input)
        && let Some(range) = text_selection(&text)
    {
        out.insert(id, range);
    }
    for child in child_views(view) {
        collect_selections(&child, wanted, out);
    }
}

fn find_input_pad(view: &NshView, input: &InputState) -> Option<Retained<NSView>> {
    if let Some(pad) = view
        .native_views()
        .into_iter()
        .find(|native| text_input::pad_owns(input, native))
    {
        return Some(pad);
    }
    // Lifted inputs host their pad on an ancestor container above the transform.
    let mut ancestor = parent_view(view);
    while let Some(host) = ancestor {
        if let Some(pad) = host
            .native_views()
            .into_iter()
            .find(|native| text_input::pad_owns(input, native))
        {
            return Some(pad);
        }
        ancestor = parent_view(&host);
    }
    None
}

/// Returns the active `NSText` editor (`NSTextView` or `NSTextField` field
/// editor) inside `view`'s input pad, if any.
pub(crate) fn find_input_text(view: &NshView, input: &InputState) -> Option<Retained<NSText>> {
    let pad = find_input_pad(view, input)?;
    let subviews = pad.subviews();
    // Check multiline (`NSScrollView` -> `NSTextView`) first so a text area's
    // placeholder `NSTextField` is never mistaken for a single-line editor.
    for sub in subviews.iter() {
        if let Ok(scroller) = sub.downcast::<NSScrollView>()
            && let Some(doc) = scroller.documentView()
            && let Ok(text_view) = doc.downcast::<NSTextView>()
        {
            return Some(Retained::into_super(text_view));
        }
    }
    for sub in subviews.iter() {
        if let Ok(field) = sub.downcast::<NSTextField>() {
            return field.currentEditor();
        }
    }
    None
}

/// Reads the current UTF-16 selection range from `text`.
pub(crate) fn text_selection(text: &NSText) -> Option<(u32, u32)> {
    let range = text.selectedRange();
    let len = text.string().length();
    clamp_selection(range.location, range.length, len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_selection_rejects_not_found_and_out_of_bounds_ranges() {
        assert_eq!(clamp_selection(0, 4, 10), Some((0, 4)));
        assert_eq!(clamp_selection(3, 0, 10), Some((3, 3)));
        assert_eq!(clamp_selection(10, 0, 10), Some((10, 10)));
        assert_eq!(clamp_selection(NSNotFound as usize, 0, 10), None);
        assert_eq!(clamp_selection(8, 5, 10), None);
        assert_eq!(clamp_selection(usize::MAX, 1, 10), None);
    }
}
