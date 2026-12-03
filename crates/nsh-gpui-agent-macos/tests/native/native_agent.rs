//! Native adapter checks: run on the process main thread with a desktop session.
//! GPUI_AGENT=0 NSH_NATIVE_AGENT_CHECK_ONLY=1 cargo test -p nsh-platform-macos --features dev-agent --test native -- --ignored

use std::{
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use block2::RcBlock;
use gpui_agent::{AgentHost as _, Op, PressButton as AgentPressButton};
use nsh_agent_actions::{Agent as StrictAgent, SemanticScene, StrictNative, TextMenu};
use nsh_base::input;
use nsh_core::{NodeId, ROOT_ID, element::desktop::window, prelude::*};
use nsh_dev::protocol::{StepOutcome, TestStep};
use nsh_gpui_agent::{NshAgentHost, PlatformKind, TEXT_MENU_ID};
use nsh_gpui_agent_macos::MacStrictNative;
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained, sel},
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSApplicationActivationPolicy, NSBackingStoreType,
        NSEventModifierFlags, NSMenu, NSMenuItem, NSModalResponseOK, NSOpenPanel, NSPasteboard,
        NSPasteboardTypeString, NSSavePanel, NSView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSPoint, NSRect, NSSize, NSString},
};
use nsh_testing::agent::{Agent as TestAgent, Model, Native as _, Scene};

use super::agent_support::{pump, until, worker, worker_for};

static MAIN_CLICKS: AtomicUsize = AtomicUsize::new(0);
static SECONDARY_CLICKS: AtomicUsize = AtomicUsize::new(0);
static KEYS: AtomicUsize = AtomicUsize::new(0);

#[component]
fn Windows() -> impl IntoElement {
    let secondary = signal(0usize);
    view()
        .size_full()
        .child(
            view()
                .test_id("main-action")
                .label("Main action")
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .w(px(320.0))
                .h(px(80.0))
                .on_press(|| {
                    MAIN_CLICKS.fetch_add(1, Ordering::SeqCst);
                }),
        )
        .child(
            view()
                .test_id("group")
                .absolute()
                .left(px(0.0))
                .top(px(100.0))
                .w(px(320.0))
                .h(px(100.0))
                .child(
                    view()
                        .test_id("child")
                        .focusable(true)
                        .w(px(100.0))
                        .h(px(40.0))
                        .on_key_down(|_: &KeyEvent| {
                            KEYS.fetch_add(1, Ordering::SeqCst);
                        }),
                ),
        )
        .child(
            view()
                .absolute()
                .left(px(0.0))
                .top(px(220.0))
                .w(px(180.0))
                .h(px(60.0))
                .origin_top_left()
                .scale(2.0)
                .child(
                    input()
                        .absolute()
                        .left(px(10.0))
                        .top(px(10.0))
                        .w(px(80.0))
                        .h(px(20.0))
                        .test_id("lifted-field")
                        .default_value("Hi"),
                ),
        )
        .child(
            view()
                .test_id("pad-cover")
                .absolute()
                .left(px(140.0))
                .top(px(240.0))
                .w(px(60.0))
                .h(px(40.0)),
        )
        .child(
            input()
                .absolute()
                .left(px(10.0))
                .top(px(310.0))
                .w(px(150.0))
                .h(px(22.0))
                .test_id("type-first"),
        )
        .child(
            input()
                .absolute()
                .left(px(200.0))
                .top(px(310.0))
                .w(px(150.0))
                .h(px(22.0))
                .test_id("type-second"),
        )
        .child(
            input()
                .absolute()
                .left(px(10.0))
                .top(px(340.0))
                .w(px(150.0))
                .h(px(40.0))
                .multiline(true)
                .default_value("Line one")
                .test_id("multiline-field"),
        )
        .child(
            input()
                .absolute()
                .left(px(200.0))
                .top(px(340.0))
                .w(px(150.0))
                .h(px(22.0))
                .masked(true)
                .default_value("secret")
                .test_id("masked-field"),
        )
        .child(
            window()
                .id("agent-secondary")
                .title("Agent secondary")
                .default_size(size(px(320.0), px(240.0)))
                .content(move || {
                    view()
                        .size_full()
                        .child(
                            view()
                                .test_id("secondary-action")
                                .label("Secondary action")
                                .absolute()
                                .left(px(20.0))
                                .top(px(20.0))
                                .w(px(100.0))
                                .h(px(40.0))
                                .on_press(move || {
                                    SECONDARY_CLICKS.fetch_add(1, Ordering::SeqCst);
                                    secondary.update(|count| *count += 1);
                                }),
                        )
                        .child(
                            text(move || format!("Secondary count: {}", secondary.get()))
                                .absolute()
                                .left(px(20.0))
                                .top(px(100.0)),
                        )
                }),
        )
}

fn call<T: Send + 'static>(
    native: &mut Option<Box<dyn StrictNative>>,
    f: impl FnOnce(&dyn StrictNative) -> T + Send + 'static,
) -> T {
    let owned = native.take().unwrap();
    let (owned, result) = worker(move || {
        let result = f(&*owned);
        (owned, result)
    });
    *native = Some(owned);
    result
}

fn call_panel<T: Send + 'static>(
    native: &mut Option<Box<dyn StrictNative>>,
    f: impl FnOnce(&dyn StrictNative) -> T + Send + 'static,
) -> T {
    let owned = native.take().unwrap();
    let (owned, result) = worker_for(20, move || {
        let result = f(&*owned);
        (owned, result)
    });
    *native = Some(owned);
    result
}

fn node(model: &Model, name: &str) -> NodeId {
    model
        .semantic_tree()
        .unwrap()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("missing node {name}"))
        .id
}

fn find(view: &NSView, id: &str) -> Option<Retained<NSView>> {
    if view
        .accessibilityIdentifier()
        .is_some_and(|value| value.to_string() == id)
    {
        return Some(view.retain());
    }
    view.subviews().iter().find_map(|child| find(&child, id))
}

fn second_window_hit_test(model: &Model, native: &mut Option<Box<dyn StrictNative>>) {
    let main = node(model, "main-action");
    let secondary = node(model, "secondary-action");
    let root = model
        .window_root("agent-secondary")
        .unwrap()
        .expect("secondary root");
    assert_ne!(root, ROOT_ID);
    call(native, move |native| {
        let at = native.bounds(secondary).unwrap().center();
        assert!(
            native.bounds(main).unwrap().contains(&at),
            "fixture must overlap in window-local coordinates"
        );
        native.target_window(root).unwrap();
        assert_eq!(native.hit_at(at).unwrap(), Some(secondary));
        native.target_window(ROOT_ID).unwrap();
        assert_eq!(native.hit_at(at).unwrap(), Some(main));
        assert!(native.target_window(NodeId::MAX).is_err());
    });
    println!("native_agent: second_window_hit_test");
}

fn lifted_pad_hit_at(model: &Model, native: &mut Option<Box<dyn StrictNative>>) {
    let field = node(model, "lifted-field");
    let cover = node(model, "pad-cover");
    call(native, move |native| {
        let bounds = native.bounds(field).unwrap();
        // The input's pad rides on the host container above the scaled
        // view: a press on it (over the editor or in its padding) is the
        // input's own hit, not an occlusion by the hosting view.
        assert_eq!(native.hit_at(bounds.center()).unwrap(), Some(field));
        let padding =
            nsh_core::geometry::point(bounds.origin.x + px(3.0), bounds.origin.y + px(3.0));
        assert_eq!(native.hit_at(padding).unwrap(), Some(field));
        // A sibling stacked over the pad keeps its presses.
        let covered = native.bounds(cover).unwrap().center();
        assert_eq!(native.hit_at(covered).unwrap(), Some(cover));
    });
    println!("native_agent: lifted_pad_hit_at");
}

fn foreign_native_view_has_no_node(native: &mut Option<Box<dyn StrictNative>>, main: &NSWindow) {
    let mtm = MainThreadMarker::from(main);
    let content = main.contentView().unwrap();
    let wrapper = NSView::initWithFrame(NSView::alloc(mtm), content.frame());
    main.setContentView(Some(&wrapper));
    wrapper.addSubview(&content);
    content.setFrame(wrapper.bounds());
    let foreign = NSView::initWithFrame(NSView::alloc(mtm), wrapper.bounds());
    wrapper.addSubview(&foreign);
    let hit = call(native, |native| {
        native.target_window(ROOT_ID).unwrap();
        native.hit_at(nsh_core::geometry::point(px(40.0), px(40.0)))
    });
    foreign.removeFromSuperview();
    main.setContentView(Some(&content));
    assert_eq!(hit.unwrap(), None);
    println!("native_agent: foreign_native_view_has_no_node");
}

fn secondary_window(mtm: MainThreadMarker) -> Retained<NSWindow> {
    NSApplication::sharedApplication(mtm)
        .windows()
        .iter()
        .find(|window| {
            window
                .contentView()
                .is_some_and(|root| find(&root, "secondary-action").is_some())
        })
        .expect("secondary window")
}

fn application_focus(
    mtm: MainThreadMarker,
    native: &mut Option<Box<dyn StrictNative>>,
    main: &NSWindow,
) {
    let app = NSApplication::sharedApplication(mtm);
    let secondary = secondary_window(mtm);
    main.makeKeyAndOrderFront(None);
    app.activate();
    main.makeKeyWindow();
    let deadline = Instant::now() + Duration::from_secs(1);
    while !(app.isActive() && main.isKeyWindow()) && Instant::now() < deadline {
        pump();
    }
    let focused = app.isActive() && (main.isKeyWindow() || secondary.isKeyWindow());
    assert_eq!(call(native, |native| native.app_focused()), focused);
    if !focused {
        println!(
            "native_agent: application activation or key status is not observable in this session"
        );
    }
    secondary.orderOut(None);
    main.orderOut(None);
    until("the surface's windows losing key status", || {
        !main.isKeyWindow() && !secondary.isKeyWindow()
    });
    assert!(!call(native, |native| native.app_focused()));
    secondary.orderFront(None);
    main.makeKeyAndOrderFront(None);
    main.makeKeyWindow();
    println!("native_agent: application_focus");
}

fn targeted_key_and_group_rejection(
    model: Arc<Model>,
    native: &mut Option<Box<dyn StrictNative>>,
    surface_key: u64,
    main: &NSWindow,
    root: &NSView,
) -> TestAgent {
    let child = node(&model, "child");
    let group = node(&model, "group");
    main.makeKeyAndOrderFront(None);
    main.makeKeyWindow();
    let view = find(root, "child").expect("mounted child");
    call(native, move |native| native.focus_node(child)).unwrap();
    assert!(
        main.firstResponder()
            .is_some_and(|responder| responder.downcast_ref::<NSView>() == Some(&*view))
    );
    // The targeted key must move focus back to the child itself.
    main.makeFirstResponder(None);
    assert!(
        !main
            .firstResponder()
            .is_some_and(|responder| responder.downcast_ref::<NSView>() == Some(&*view))
    );
    let secondary = secondary_window(MainThreadMarker::from(main));
    secondary.makeKeyAndOrderFront(None);
    secondary.makeKeyWindow();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !secondary.isKeyWindow() && Instant::now() < deadline {
        pump();
    }
    let secondary_key = secondary.isKeyWindow();
    let owned = native.take().unwrap();
    let strict_model = model.clone();
    let agent = worker(move || {
        let agent = StrictAgent::requiring_native_hit_test(strict_model, owned);
        agent.key_node(child, "a").unwrap();
        agent
    });
    until("the child's targeted key", || {
        KEYS.load(Ordering::SeqCst) == 1
    });
    if secondary_key {
        assert!(main.isKeyWindow());
    } else {
        eprintln!("native_agent: key window changes are not observable in this session");
    }
    assert!(
        main.firstResponder()
            .is_some_and(|responder| responder.downcast_ref::<NSView>() == Some(&*view))
    );
    // A refused request leaves the key window where it was.
    secondary.makeKeyAndOrderFront(None);
    secondary.makeKeyWindow();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !secondary.isKeyWindow() && Instant::now() < deadline {
        pump();
    }
    let secondary_key = secondary.isKeyWindow();
    let _agent = worker(move || {
        assert_eq!(
            agent.key_node(group, "a").unwrap_err(),
            format!("node {group} cannot receive native focus")
        );
        assert!(agent.key_node(NodeId::MAX, "a").is_err());
        agent
    });
    pump();
    if secondary_key {
        assert!(secondary.isKeyWindow());
    }
    assert_eq!(KEYS.load(Ordering::SeqCst), 1);
    println!("native_agent: targeted_key_and_group_rejection");
    TestAgent::new(
        model.clone(),
        Box::new(MacStrictNative::new(
            surface_key,
            Arc::new(AtomicBool::new(true)),
        )),
    )
}

fn named_click_changes_only_secondary(agent: TestAgent, model: Arc<Model>, secondary: &NSWindow) {
    secondary.makeKeyAndOrderFront(None);
    secondary.makeKeyWindow();
    worker(move || {
        let outcome = agent.take(TestStep::Press {
            selector: "label:Secondary action".into(),
        });
        assert!(matches!(outcome, StepOutcome::Done { .. }), "{outcome:?}");
        // The press lands now; the count's text arrives with a later mount batch.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !model
            .texts()
            .unwrap()
            .iter()
            .any(|text| text == "Secondary count: 1")
        {
            assert!(
                Instant::now() < deadline,
                "the secondary count never updated: clicks {}, texts {:?}",
                SECONDARY_CLICKS.load(Ordering::SeqCst),
                model.texts()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(SECONDARY_CLICKS.load(Ordering::SeqCst), 1);
        assert_eq!(MAIN_CLICKS.load(Ordering::SeqCst), 0);
    });
    println!("native_agent: named_click_changes_only_secondary");
}

/// nsh-gpui-agent#14: a bare `type` into one input right after typing into
/// another must move the focus first - the keys belong to the target, not
/// to the input the last type left focused.
fn type_moves_focus_to_the_target_input(model: Arc<Model>, surface_key: u64, main: &NSWindow) {
    main.makeKeyAndOrderFront(None);
    main.makeKeyWindow();
    until("the type-first input", || {
        model
            .semantic_tree()
            .unwrap()
            .iter()
            .any(|node| node.test_id.as_deref() == Some("type-first"))
    });
    let first = node(&model, "type-first");
    let second = node(&model, "type-second");
    let strict_model = model.clone();
    let alive = Arc::new(AtomicBool::new(true));
    let key = surface_key;
    let _agent = worker(move || {
        let native = Box::new(MacStrictNative::new(key, alive)) as Box<dyn StrictNative>;
        let agent = StrictAgent::requiring_native_hit_test(strict_model, native);
        agent.type_node(first, "abc").unwrap();
        agent.type_node(second, "def").unwrap();
        agent
    });
    let alive = Arc::new(AtomicBool::new(true));
    let key = surface_key;
    let (first_text, second_text) = worker(move || {
        let native = MacStrictNative::new(key, alive);
        (native.input_text(first), native.input_text(second))
    });
    assert_eq!(
        second_text.as_deref(),
        Some("def"),
        "type-second holds {second_text:?}"
    );
    assert_eq!(
        first_text.as_deref(),
        Some("abc"),
        "type-first holds {first_text:?}"
    );
    println!("native_agent: type_moves_focus_to_the_target_input");
}

struct PasteboardGuard(Option<String>);

impl PasteboardGuard {
    fn save() -> Self {
        let board = NSPasteboard::generalPasteboard();
        // SAFETY: `NSPasteboardTypeString` is an immutable AppKit constant.
        let prev = board
            .stringForType(unsafe { NSPasteboardTypeString })
            .map(|s| s.to_string());
        Self(prev)
    }
}

impl Drop for PasteboardGuard {
    fn drop(&mut self) {
        let board = NSPasteboard::generalPasteboard();
        board.clearContents();
        if let Some(prev) = &self.0 {
            // SAFETY: `NSPasteboardTypeString` is an immutable AppKit constant.
            board.setString_forType(&NSString::from_str(prev), unsafe { NSPasteboardTypeString });
        }
    }
}

fn wait_for_text_menu(agent: &StrictAgent) -> TextMenu {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(menu) = agent.native_text_menu() {
            return menu;
        }
        assert!(
            Instant::now() < deadline,
            "AppKit text menu never opened after secondary press"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Installs a standard macOS Edit menu bar (`Cut`, `Copy`, `Paste`, `Select All`)
/// on the test `NSApplication`, matching standalone `nsh_platform_macos::run_app`
/// so AppKit routes `cmd+a`/`cmd+c`/`cmd+v` to `NSTextView` / `FieldEditor`.
fn install_edit_menu(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    let bar = NSMenu::new(mtm);
    let edit_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Edit"));
    for (title, action, key) in [
        ("Cut", sel!(cut:), "x"),
        ("Copy", sel!(copy:), "c"),
        ("Paste", sel!(paste:), "v"),
        ("Select All", sel!(selectAll:), "a"),
    ] {
        // SAFETY: standard AppKit responder-chain edit actions.
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(key),
            )
        };
        item.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
        edit_menu.addItem(&item);
    }
    // SAFETY: submenu holder item with no action.
    let holder = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str("Edit"),
            None,
            &NSString::new(),
        )
    };
    holder.setSubmenu(Some(&edit_menu));
    bar.addItem(&holder);
    app.setMainMenu(Some(&bar));
}

fn input_selections_clipboard_and_text_menu(model: Arc<Model>, surface_key: u64, main: &NSWindow) {
    let _pasteboard = PasteboardGuard::save();
    install_edit_menu(MainThreadMarker::from(main));
    main.makeKeyAndOrderFront(None);
    main.makeKeyWindow();
    until("the multiline and masked inputs", || {
        let nodes = model.semantic_tree().unwrap();
        nodes
            .iter()
            .any(|node| node.test_id.as_deref() == Some("multiline-field"))
            && nodes
                .iter()
                .any(|node| node.test_id.as_deref() == Some("masked-field"))
    });
    let first = node(&model, "type-first");
    let second = node(&model, "type-second");
    let multiline = node(&model, "multiline-field");
    let lifted = node(&model, "lifted-field");
    let masked = node(&model, "masked-field");

    // Verify pasteboard helpers run cleanly directly on the main thread without deadlocking.
    let main_thread_native = MacStrictNative::new(surface_key, Arc::new(AtomicBool::new(true)));
    assert!(main_thread_native.clipboard_generation().is_some());
    assert_eq!(
        main_thread_native.clipboard_text_is("__nsh_gpui_agent_nonexistent_sentinel__"),
        Some(false)
    );

    let strict_model = model.clone();
    worker(move || {
        let native = Box::new(MacStrictNative::new(
            surface_key,
            Arc::new(AtomicBool::new(true)),
        )) as Box<dyn StrictNative>;
        let agent = Arc::new(StrictAgent::requiring_native_hit_test(strict_model, native));
        // Ensure any open AppKit NSMenu is cancelled even if an assertion panics,
        // so the main thread's modal tracking loop always unwinds.
        struct MenuCloseGuard(MacStrictNative);
        impl Drop for MenuCloseGuard {
            fn drop(&mut self) {
                let _ = self.0.close_menu();
            }
        }
        let _menu_guard = MenuCloseGuard(MacStrictNative::new(
            surface_key,
            Arc::new(AtomicBool::new(true)),
        ));

        let mut host =
            NshAgentHost::new("Native Shell", PlatformKind::Desktop, agent.clone()).unwrap();

        // 1. Selections on single-line, multiline, lifted, and unfocused inputs.
        agent.set_value_node(first, "hello world").unwrap();
        let selections = agent.native_input_selections(&[first, second, multiline, lifted]);
        assert_eq!(selections.get(&first), Some(&(11, 11)), "{selections:?}");
        assert!(
            !selections.contains_key(&second),
            "unfocused NSTextField should have no selection: {selections:?}"
        );
        assert!(
            selections.contains_key(&multiline),
            "NSTextView should report its selection: {selections:?}"
        );

        agent.key_node(first, "cmd+a").unwrap();
        assert_eq!(
            agent.native_input_selections(&[first]).get(&first),
            Some(&(0, 11))
        );
        let snap = host.snapshot();
        let first_node = snap
            .nodes
            .iter()
            .flat_map(collect_ui_nodes)
            .find(|n| n.id == "type-first")
            .expect("type-first in snapshot");
        assert!(
            first_node.states.iter().any(|s| s == "selection: 0-11"),
            "snapshot states: {:?}",
            first_node.states
        );

        // Lifted input selection also reads cleanly.
        agent.key_node(lifted, "cmd+a").unwrap();
        assert_eq!(
            agent.native_input_selections(&[lifted]).get(&lifted),
            Some(&(0, 2))
        );

        // 2. Real clipboard generation + text comparison via cmd+c / cmd+v.
        let paste_before_copy = host.dispatch(&Op::key("type-second", "cmd+v"));
        assert!(
            paste_before_copy.is_err(),
            "foreign clipboard paste must be refused"
        );
        agent.key_node(first, "cmd+a").unwrap();
        agent.key_node(first, "cmd+c").unwrap();
        assert_eq!(agent.clipboard_owned(), Some(true));
        agent.set_value_node(second, "").unwrap();
        agent.key_node(second, "cmd+v").unwrap();
        assert_eq!(
            agent.native_input_text(second).as_deref(),
            Some("hello world")
        );

        let right_click = |target: &str| Op::Press {
            target: Some(target.into()),
            x: None,
            y: None,
            within: None,
            expect_fingerprint: None,
            button: AgentPressButton::Secondary,
            modifiers: Vec::new(),
        };

        // 3. Real AppKit NSMenu text menu tracking + snapshot + press_text_menu_item.
        agent.set_value_node(first, "menu clip").unwrap();
        // Caret at end -> insertion menu on right-click.
        host.dispatch(&right_click("type-first")).unwrap();
        let insertion_menu = wait_for_text_menu(&agent);
        assert_eq!(
            insertion_menu.kind,
            TextMenu::INSERTION,
            "{insertion_menu:?}"
        );
        assert_eq!(insertion_menu.field, Some(first), "{insertion_menu:?}");
        assert!(
            insertion_menu.items.iter().any(|w| w == "paste"),
            "insertion menu should have paste: {insertion_menu:?}"
        );
        assert!(
            !insertion_menu
                .items
                .iter()
                .any(|w| w == "cut" || w == "copy"),
            "bare caret menu must not expose disabled cut/copy: {insertion_menu:?}"
        );
        // Snapshot while menu is open must expose system-text-menu.
        let menu_snap = host.snapshot();
        let menu_node = menu_snap
            .nodes
            .iter()
            .find(|n| n.id == TEXT_MENU_ID)
            .expect("system-text-menu in snapshot");
        assert_eq!(menu_node.role, "menu");
        assert!(menu_node.states.iter().any(|s| s == "system"));
        assert!(menu_node.states.iter().any(|s| s == TextMenu::INSERTION));
        assert!(menu_node.states.iter().any(|s| s == "field: type-first"));
        assert!(
            menu_node
                .children
                .iter()
                .any(|item| item.id == "system-text-menu-paste" && item.enabled),
            "menu children: {:?}",
            menu_node.children
        );

        // Close insertion menu cleanly and verify tracking clears.
        _menu_guard.0.close_menu().unwrap();
        assert!(agent.native_text_menu().is_none());

        // Select all, then right-click -> selection menu with cut/copy/paste.
        agent.key_node(first, "cmd+a").unwrap();
        assert_eq!(
            agent.native_input_selections(&[first]).get(&first),
            Some(&(0, 9))
        );
        host.dispatch(&right_click("type-first")).unwrap();
        let selection_menu = wait_for_text_menu(&agent);
        assert_eq!(
            selection_menu.kind,
            TextMenu::SELECTION,
            "{selection_menu:?}"
        );
        assert_eq!(selection_menu.field, Some(first), "{selection_menu:?}");
        assert!(
            selection_menu.items.iter().any(|w| w == "copy"),
            "selection menu should have copy: {selection_menu:?}"
        );
        assert!(
            selection_menu.items.iter().any(|w| w == "cut"),
            "selection menu should have cut: {selection_menu:?}"
        );
        // Press copy through the text menu -> updates clipboard & ownership.
        host.dispatch(&Op::click("system-text-menu-copy")).unwrap();
        assert!(agent.native_text_menu().is_none());
        assert_eq!(agent.clipboard_owned(), Some(true));

        // Paste through the text menu into type-second!
        agent.set_value_node(second, "").unwrap();
        host.dispatch(&right_click("type-second")).unwrap();
        let paste_menu = wait_for_text_menu(&agent);
        assert_eq!(paste_menu.field, Some(second), "{paste_menu:?}");
        assert!(
            paste_menu.items.iter().any(|w| w == "paste"),
            "paste menu should have paste: {paste_menu:?}"
        );
        host.dispatch(&Op::click("system-text-menu-paste")).unwrap();
        assert!(agent.native_text_menu().is_none());
        assert_eq!(
            agent.native_input_text(second).as_deref(),
            Some("menu clip")
        );

        // Cut through the text menu on multiline NSTextView (`multiline-field`).
        agent.key_node(multiline, "cmd+a").unwrap();
        host.dispatch(&right_click("multiline-field")).unwrap();
        let multi_menu = wait_for_text_menu(&agent);
        assert_eq!(multi_menu.kind, TextMenu::SELECTION, "{multi_menu:?}");
        assert_eq!(multi_menu.field, Some(multiline), "{multi_menu:?}");
        assert!(
            multi_menu.items.iter().any(|w| w == "cut"),
            "multiline selection menu should have cut: {multi_menu:?}"
        );
        host.dispatch(&Op::click("system-text-menu-cut")).unwrap();
        assert!(agent.native_text_menu().is_none());
        assert_eq!(agent.native_input_text(multiline).as_deref(), Some(""));
        assert_eq!(agent.clipboard_owned(), Some(true));

        // 4. Masked field hides menu items and refuses cut/copy.
        _menu_guard.0.focus_node(masked).unwrap();
        agent.key_node(masked, "cmd+a").unwrap();
        host.dispatch(&right_click("masked-field")).unwrap();
        let masked_menu = wait_for_text_menu(&agent);
        assert_eq!(masked_menu.field, Some(masked), "{masked_menu:?}");
        assert!(
            masked_menu.items.is_empty(),
            "masked field text menu must expose no items: {masked_menu:?}"
        );
        assert!(host.dispatch(&Op::click("system-text-menu-copy")).is_err());
        assert!(host.dispatch(&Op::click("system-text-menu-cut")).is_err());
        // Close the masked menu cleanly via `close_menu` so main thread unwinds.
        _menu_guard.0.close_menu().unwrap();
        assert!(agent.native_text_menu().is_none());
    });
    println!("native_agent: input_selections_clipboard_and_text_menu");
}

fn file_panels(surface_key: u64, main: &NSWindow) {
    let mut native = Some(Box::new(MacStrictNative::new(
        surface_key,
        Arc::new(AtomicBool::new(true)),
    )) as Box<dyn StrictNative>);
    let root = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("nsh-agent-file-panel-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    // SAFETY: the harness runs on one test at a time and the panels below are
    // driven before this test returns.
    unsafe { std::env::set_var("GPUI_AGENT_FILE_ROOT", &root) };

    let open_target = root.join("chosen.txt");
    std::fs::write(&open_target, b"chosen").unwrap();
    let save_target = root.join("saved-name.txt");

    let mtm = MainThreadMarker::from(main);

    // A real open panel as a sheet. The completion block records only the
    // modal response; the panel itself stays alive in this scope for the
    // URL assertion.
    let open = NSOpenPanel::new(mtm);
    open.setCanChooseFiles(true);
    open.setCanChooseDirectories(false);
    let open_response = Arc::new(std::sync::Mutex::new(None));
    let record = open_response.clone();
    let open_block = RcBlock::new(move |response| {
        *record.lock().unwrap() = Some(response);
    });
    open.beginSheetModalForWindow_completionHandler(main, &open_block);
    pump();
    let result = call_panel(&mut native, {
        let open_target = open_target.clone();
        move |native| native.choose_file_panel(&open_target)
    });
    if let Err(error) = &result {
        eprintln!(
            "open panel driver error {error}; completion {:?}; visible {} key {} directory {:?}",
            open_response.lock().unwrap(),
            open.isVisible(),
            open.isKeyWindow(),
            open.directoryURL()
                .and_then(|url| url.path().map(|path| path.to_string()))
        );
        eprintln!(
            "open panel urls {:?}, first responder {:?}",
            open.URLs()
                .iter()
                .filter_map(|url| url.path().map(|path| path.to_string()))
                .collect::<Vec<_>>(),
            open.firstResponder()
                .map(|item| item.class().name().to_string_lossy().into_owned())
        );
    }
    result.unwrap();
    until("the open panel completion", || {
        open_response.lock().unwrap().is_some()
    });
    assert_eq!(*open_response.lock().unwrap(), Some(NSModalResponseOK));
    let chosen = open
        .URLs()
        .iter()
        .next()
        .and_then(|url| url.path().map(|path| path.to_string()))
        .expect("the open panel chose a file");
    assert_eq!(
        std::path::PathBuf::from(chosen).canonicalize().unwrap(),
        open_target.canonicalize().unwrap()
    );

    // A real save panel as a sheet. Saving returns the URL; AppKit does not
    // create the file.
    let save = NSSavePanel::new(mtm);
    save.setNameFieldStringValue(&NSString::from_str("wrong.txt"));
    let save_response = Arc::new(std::sync::Mutex::new(None));
    let record = save_response.clone();
    let save_block = RcBlock::new(move |response| {
        *record.lock().unwrap() = Some(response);
    });
    save.beginSheetModalForWindow_completionHandler(main, &save_block);
    pump();
    let result = call_panel(&mut native, {
        let save_target = save_target.clone();
        move |native| native.choose_file_panel(&save_target)
    });
    if let Err(error) = &result {
        eprintln!(
            "save panel driver error {error}; completion {:?}; visible {} key {} directory {:?}; name {:?}; first responder {:?}",
            save_response.lock().unwrap(),
            save.isVisible(),
            save.isKeyWindow(),
            save.directoryURL()
                .and_then(|url| url.path().map(|path| path.to_string())),
            save.nameFieldStringValue().to_string(),
            save.firstResponder()
                .map(|item| item.class().name().to_string_lossy().into_owned())
        );
    }
    result.unwrap();
    until("the save panel completion", || {
        save_response.lock().unwrap().is_some()
    });
    assert_eq!(*save_response.lock().unwrap(), Some(NSModalResponseOK));
    let chosen = save
        .URL()
        .and_then(|url| url.path().map(|path| path.to_string()))
        .expect("the save panel chose a file");
    assert_eq!(std::path::PathBuf::from(chosen), save_target);

    // The confinement is enforced before a panel is touched, even while one
    // is showing.
    let refused = NSSavePanel::new(mtm);
    let refused_response = Arc::new(std::sync::Mutex::new(None));
    let record = refused_response.clone();
    let refused_block = RcBlock::new(move |response| {
        *record.lock().unwrap() = Some(response);
    });
    refused.beginSheetModalForWindow_completionHandler(main, &refused_block);
    pump();
    let result = call_panel(&mut native, |native| {
        native.choose_file_panel(std::path::Path::new("/etc/passwd"))
    });
    assert!(result.is_err(), "outside the scratch root must be refused");
    unsafe { refused.cancel(None) };
    until("the refused save panel cancellation", || {
        refused_response.lock().unwrap().is_some()
    });

    let _ = std::fs::remove_dir_all(&root);
    println!("native_agent: file_panels");
}

fn collect_ui_nodes(node: &gpui_agent::UiNode) -> Vec<&gpui_agent::UiNode> {
    let mut out = vec![node];
    for child in &node.children {
        out.extend(collect_ui_nodes(child));
    }
    out
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().expect("native checks need the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    app.finishLaunching();
    MAIN_CLICKS.store(0, Ordering::SeqCst);
    SECONDARY_CLICKS.store(0, Ordering::SeqCst);
    KEYS.store(0, Ordering::SeqCst);
    // SAFETY: AppKit windows are created and retained on the main thread.
    let main = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(480.0, 420.0)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: This scope owns the window until after closing it.
    unsafe { main.setReleasedWhenClosed(false) };
    let surface: Rc<platform::AppView> = platform::AppView::new(
        mtm,
        platform::AppOptions {
            size: (480, 420),
            ..Default::default()
        },
    );
    let key = surface.surface_handle().key();
    let model =
        nsh_gpui_agent_macos::surface_model(key).expect("the surface hook attached a model");
    let native = Box::new(MacStrictNative::new(key, Arc::new(AtomicBool::new(true))))
        as Box<dyn StrictNative>;
    let mut native = Some(native);
    main.setContentView(Some(&surface.view()));
    surface.load(platform::App::Rust(platform::Root::of::<Windows>()));
    main.makeKeyAndOrderFront(None);
    app.activate();
    until("the secondary control", || {
        model
            .semantic_tree()
            .unwrap()
            .iter()
            .any(|node| node.test_id.as_deref() == Some("secondary-action"))
    });
    until("the secondary window", || {
        model.window_root("agent-secondary").unwrap().is_some()
    });
    // Embedded windows do not use run_app's key-window lifecycle.
    main.makeKeyWindow();
    application_focus(mtm, &mut native, &main);
    until("the lifted input", || {
        model
            .semantic_tree()
            .unwrap()
            .iter()
            .any(|node| node.test_id.as_deref() == Some("lifted-field"))
    });
    second_window_hit_test(&model, &mut native);
    lifted_pad_hit_at(&model, &mut native);
    foreign_native_view_has_no_node(&mut native, &main);
    let agent =
        targeted_key_and_group_rejection(model.clone(), &mut native, key, &main, &surface.view());
    type_moves_focus_to_the_target_input(model.clone(), key, &main);
    input_selections_clipboard_and_text_menu(model.clone(), key, &main);
    file_panels(key, &main);
    named_click_changes_only_secondary(agent, model, &secondary_window(mtm));
    surface.stop();
    main.close();
}
