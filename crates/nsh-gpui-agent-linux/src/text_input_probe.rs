//! Main-thread GTK probes for input selections and the clipboard.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

use nsh_core::NodeId;
use nsh_platform_linux::{
    dev::DevSurfaceView,
    gtk4::{self as gtk, gdk, gio, glib, prelude::*},
};

const CLIPBOARD_READ: Duration = Duration::from_secs(2);

/// The process-local clipboard generation seen by one strict native.
///
/// The signal connection lives with GDK's process-wide clipboard, but its
/// closure holds only a weak counter: no surface, widget or native driver is
/// retained. Although the signal is documented as an ownership change, GTK's
/// clipboard emits it from every backend/local claim, including a same-owner
/// or mutated-content claim; writes before installation cannot become this
/// run's owned clip, so the process-local count only has to move from then on.
/// Installation and every GDK object access happen on the GTK main thread;
/// workers read only the atomics.
pub(crate) struct ClipboardProbe {
    generation: AtomicU64,
    installed: AtomicBool,
}

impl ClipboardProbe {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            generation: AtomicU64::new(0),
            installed: AtomicBool::new(false),
        })
    }

    pub(crate) fn install(probe: &Arc<Self>) {
        let weak = Arc::downgrade(probe);
        let install = move || {
            if !gtk::is_initialized_main_thread() {
                return;
            }
            let Some(display) = gdk::Display::default() else {
                return;
            };
            let clipboard = display.clipboard();
            let changed = weak.clone();
            clipboard.connect_changed(move |_| {
                if let Some(probe) = changed.upgrade() {
                    probe.generation.fetch_add(1, Ordering::AcqRel);
                }
            });
            if let Some(probe) = weak.upgrade() {
                probe.installed.store(true, Ordering::Release);
            }
        };
        if gtk::is_initialized_main_thread() {
            install();
        } else {
            glib::MainContext::default().invoke(install);
        }
    }

    pub(crate) fn generation(&self) -> Option<u64> {
        self.installed
            .load(Ordering::Acquire)
            .then(|| self.generation.load(Ordering::Acquire))
    }
}

/// Compares the clipboard's text with `expected` inside the main-thread read
/// callback. The strict worker waits off-main for a bounded time; the clipboard
/// text itself is never returned, logged or stored.
pub(crate) fn clipboard_text_is(expected: &str) -> Option<bool> {
    if gtk::is_initialized_main_thread() {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    let expected = expected.to_owned();
    glib::MainContext::default().invoke(move || {
        if !gtk::is_initialized_main_thread() {
            let _ = tx.send(None);
            return;
        }
        let Some(display) = gdk::Display::default() else {
            let _ = tx.send(None);
            return;
        };
        display
            .clipboard()
            .read_text_async(None::<&gio::Cancellable>, move |result| {
                let answer = result
                    .ok()
                    .map(|text| text.is_some_and(|text| text.as_str() == expected));
                let _ = tx.send(answer);
            });
    });
    rx.recv_timeout(CLIPBOARD_READ).ok().flatten()
}

/// A GTK text editor hosted inside an input's node widget.
#[derive(Clone)]
pub(crate) enum Editor {
    Line(gtk::Text),
    Area(gtk::TextView),
}

impl Editor {
    pub(crate) fn widget(&self) -> gtk::Widget {
        match self {
            Self::Line(text) => text.clone().upcast(),
            Self::Area(view) => view.clone().upcast(),
        }
    }

    pub(crate) fn direct(widget: &gtk::Widget) -> Option<Self> {
        if let Some(text) = widget.downcast_ref::<gtk::Text>() {
            return Some(Self::Line(text.clone()));
        }
        widget
            .downcast_ref::<gtk::TextView>()
            .map(|view| Self::Area(view.clone()))
    }

    pub(crate) fn text(&self) -> String {
        match self {
            Self::Line(text) => text.text().into(),
            Self::Area(view) => {
                let buffer = view.buffer();
                buffer
                    .text(&buffer.start_iter(), &buffer.end_iter(), false)
                    .into()
            }
        }
    }

    /// The selection or caret in GTK character offsets, `start <= end`.
    pub(crate) fn selection_chars(&self) -> (i32, i32) {
        let unordered = match self {
            Self::Line(text) => text.selection_bounds().unwrap_or_else(|| {
                let caret = text.position();
                (caret, caret)
            }),
            Self::Area(view) => {
                let buffer = view.buffer();
                let insert = buffer.iter_at_mark(&buffer.get_insert()).offset();
                let bound = buffer.iter_at_mark(&buffer.selection_bound()).offset();
                (insert, bound)
            }
        };
        (unordered.0.min(unordered.1), unordered.0.max(unordered.1))
    }

    pub(crate) fn selection_utf16(&self) -> (u32, u32) {
        let text = self.text();
        let (start, end) = self.selection_chars();
        (char_to_utf16(&text, start), char_to_utf16(&text, end))
    }

    pub(crate) fn editable(&self) -> bool {
        match self {
            Self::Line(text) => text.is_editable(),
            Self::Area(view) => view.is_editable(),
        }
    }

    pub(crate) fn masked(&self) -> bool {
        match self {
            // Visibility can be toggled in the field's menu; the input's
            // purpose keeps the semantic password/PIN identity. NSH gives
            // secure single-line and multiline inputs the same purpose.
            Self::Line(text) => purpose_masked(text.input_purpose()),
            Self::Area(view) => purpose_masked(view.input_purpose()),
        }
    }

    pub(crate) fn has_text(&self) -> bool {
        match self {
            Self::Line(text) => text.text_length() > 0,
            Self::Area(view) => view.buffer().char_count() > 0,
        }
    }

    pub(crate) fn insert_emoji_enabled(&self) -> bool {
        let hints = match self {
            Self::Line(text) => text.input_hints(),
            Self::Area(view) => view.input_hints(),
        };
        self.editable() && !hints.contains(gtk::InputHints::NO_EMOJI)
    }
}

/// The first GTK text editor in `widget`'s subtree.
pub(crate) fn find_editor(widget: &gtk::Widget) -> Option<Editor> {
    if let Some(editor) = Editor::direct(widget) {
        return Some(editor);
    }
    let mut child = widget.first_child();
    while let Some(now) = child {
        if let Some(editor) = find_editor(&now) {
            return Some(editor);
        }
        child = now.next_sibling();
    }
    None
}

/// The UTF-16 selection ranges of the requested inputs, read in this one
/// main-thread tree walk.
pub(crate) fn input_selections(
    surface: &DevSurfaceView<'_>,
    ids: &[NodeId],
) -> HashMap<NodeId, (u32, u32)> {
    let mut out = HashMap::new();
    for id in ids {
        if let Some(widget) = surface.widget(*id)
            && let Some(editor) = find_editor(&widget)
        {
            out.insert(*id, editor.selection_utf16());
        }
    }
    out
}

/// Whether GTK input purpose `purpose` identifies a password/PIN field.
fn purpose_masked(purpose: gtk::InputPurpose) -> bool {
    matches!(
        purpose,
        gtk::InputPurpose::Password | gtk::InputPurpose::Pin
    )
}

/// The UTF-16 offset of GTK character offset `chars` in `text`, clamped to
/// the text's ends. GTK offsets count Unicode scalar values; NSH offsets
/// count UTF-16 code units.
pub(crate) fn char_to_utf16(text: &str, chars: i32) -> u32 {
    let chars = chars.max(0) as usize;
    text.chars()
        .take(chars)
        .map(char::len_utf16)
        .sum::<usize>()
        .min(u32::MAX as usize) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_and_pin_purposes_are_masked_for_every_editor_kind() {
        assert!(purpose_masked(gtk::InputPurpose::Password));
        assert!(purpose_masked(gtk::InputPurpose::Pin));
        assert!(!purpose_masked(gtk::InputPurpose::FreeForm));
        assert!(!purpose_masked(gtk::InputPurpose::Alpha));
        assert!(!purpose_masked(gtk::InputPurpose::Digits));
    }

    #[test]
    fn utf16_offsets_convert_and_clamp_character_offsets() {
        let text = "a😀bé";
        assert_eq!(char_to_utf16(text, -3), 0);
        assert_eq!(char_to_utf16(text, 0), 0);
        assert_eq!(char_to_utf16(text, 1), 1);
        assert_eq!(char_to_utf16(text, 2), 3);
        assert_eq!(char_to_utf16(text, 3), 4);
        assert_eq!(char_to_utf16(text, 4), 5);
        assert_eq!(char_to_utf16(text, 99), 5);
    }
}
