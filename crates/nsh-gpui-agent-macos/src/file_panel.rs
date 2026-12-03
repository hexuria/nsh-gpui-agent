//! Driving AppKit's real open and save panels through keyboard input.
//!
//! Modern `NSOpenPanel`/`NSSavePanel` content is an `NSRemoteView`, so the
//! panel's controls cannot be reached as AppKit subviews. The driver instead
//! proves that the one visible panel belongs to this process, activates it,
//! and types through its own keyboard interface: Command-Shift-G opens the
//! panel's Go-to-folder field, the scratch-confined path is typed there, and
//! Return accepts it. Paths are confined out-of-band through
//! `--gpui-agent-file-root`; a request cannot widen that root.

use std::{
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use dispatch2::DispatchQueue;
use nsh_agent_actions::confined_file_panel_path;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSOpenPanel, NSSavePanel};
use objc2_core_graphics::{CGEvent, CGEventFlags, CGEventTapLocation};

/// The process command-line option naming the only directory file panels may
/// choose inside. It is deliberately outside the recipe/request: a recipe can
/// name a path, never widen the root.
pub const FILE_ROOT_ARG: &str = "--gpui-agent-file-root";

/// The process launch environment variable used when the platform launcher
/// cannot add a command-line option. It has the same confinement meaning and
/// must agree with [`FILE_ROOT_ARG`] when both are present.
pub const FILE_ROOT_ENV: &str = "GPUI_AGENT_FILE_ROOT";

const KEY_G: u16 = 5;
const KEY_RETURN: u16 = 36;
const CHAR_KEY: u16 = 0;
const KEY_STEP: Duration = Duration::from_millis(24);
const PANEL_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PanelKind {
    Open,
    Save,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PanelRef {
    kind: PanelKind,
    number: isize,
}

fn on_main<R: Send>(f: impl FnOnce(MainThreadMarker) -> R + Send) -> R {
    if let Some(mtm) = MainThreadMarker::new() {
        return f(mtm);
    }
    let mut out = None;
    let slot = &mut out;
    DispatchQueue::main().exec_sync(move || {
        let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
        *slot = Some(f(mtm));
    });
    out.expect("the main queue closure ran")
}

fn find_panel(mtm: MainThreadMarker) -> Result<Option<PanelRef>, String> {
    let app = NSApplication::sharedApplication(mtm);
    let mut panels = Vec::new();
    for window in app.windows().iter() {
        if !window.isVisible() {
            continue;
        }
        let retained = window.clone();
        let (kind, is_panel) = if retained.clone().downcast::<NSOpenPanel>().is_ok() {
            (PanelKind::Open, true)
        } else if retained.downcast::<NSSavePanel>().is_ok() {
            (PanelKind::Save, true)
        } else {
            (PanelKind::Open, false)
        };
        if is_panel {
            panels.push(PanelRef {
                kind,
                number: window.windowNumber(),
            });
        }
    }
    match panels.len() {
        0 => Ok(None),
        1 => Ok(Some(panels[0])),
        _ => Err("more than one file panel shows; refusing to guess".into()),
    }
}

fn with_open_panel<R>(
    mtm: MainThreadMarker,
    panel: PanelRef,
    open: impl FnOnce(&NSOpenPanel) -> R,
    save: impl FnOnce(&NSSavePanel) -> R,
) -> Result<R, String> {
    let app = NSApplication::sharedApplication(mtm);
    for window in app.windows().iter() {
        if window.windowNumber() != panel.number || !window.isVisible() {
            continue;
        }
        let retained = window.clone();
        match panel.kind {
            PanelKind::Open => {
                let panel = retained
                    .downcast::<NSOpenPanel>()
                    .map_err(|_| "the file panel changed while it was driven".to_owned())?;
                return Ok(open(&panel));
            }
            PanelKind::Save => {
                let panel = retained
                    .downcast::<NSSavePanel>()
                    .map_err(|_| "the file panel changed while it was driven".to_owned())?;
                return Ok(save(&panel));
            }
        }
    }
    Err("the file panel closed before the path was accepted".into())
}

fn activate_panel(panel: PanelRef) -> Result<(), String> {
    on_main(move |mtm| {
        let app = NSApplication::sharedApplication(mtm);
        app.activate();
        with_open_panel(
            mtm,
            panel,
            |panel| panel.makeKeyWindow(),
            |panel| panel.makeKeyWindow(),
        )
    })?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let key = on_main(move |mtm| {
            with_open_panel(
                mtm,
                panel,
                |panel| panel.isKeyWindow(),
                |panel| panel.isKeyWindow(),
            )
        })?;
        if key {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("the file panel did not become the key window".into());
        }
        thread::sleep(Duration::from_millis(30));
    }
}

fn post_key(code: u16, flags: CGEventFlags, text: Option<&str>) -> Result<(), String> {
    for down in [true, false] {
        let event = CGEvent::new_keyboard_event(None, code, down)
            .ok_or_else(|| "cannot create a keyboard event".to_owned())?;
        CGEvent::set_flags(Some(&event), flags);
        if down && let Some(text) = text {
            let utf16: Vec<u16> = text.encode_utf16().collect();
            // SAFETY: `utf16` lives for this call and its length is exact.
            unsafe {
                CGEvent::keyboard_set_unicode_string(
                    Some(&event),
                    utf16.len() as u64,
                    utf16.as_ptr(),
                );
            }
        }
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
        thread::sleep(Duration::from_millis(4));
    }
    thread::sleep(KEY_STEP);
    Ok(())
}

fn type_text(text: &str) -> Result<(), String> {
    for ch in text.chars() {
        post_key(CHAR_KEY, CGEventFlags::empty(), Some(&ch.to_string()))?;
    }
    Ok(())
}

fn press_return() -> Result<(), String> {
    post_key(KEY_RETURN, CGEventFlags::empty(), Some("\r"))
}

fn goto_folder() -> Result<(), String> {
    post_key(
        KEY_G,
        CGEventFlags::MaskCommand | CGEventFlags::MaskShift,
        Some("g"),
    )
}

fn url_path_string(url: &objc2_foundation::NSURL) -> Option<String> {
    url.path().map(|path| path.to_string())
}

fn same_path(a: &str, b: &Path) -> bool {
    let a = PathBuf::from(a);
    let a = a.canonicalize().unwrap_or(a);
    let b = b.canonicalize().unwrap_or_else(|_| b.to_path_buf());
    a == b
}

fn verify_panel(panel: PanelRef, directory: &Path, save_name: Option<&str>) -> Result<(), String> {
    on_main(move |mtm| {
        with_open_panel(
            mtm,
            panel,
            |panel| {
                let shown = panel
                    .directoryURL()
                    .as_deref()
                    .and_then(url_path_string)
                    .ok_or_else(|| "the open panel does not show a directory".to_owned())?;
                if same_path(&shown, directory) {
                    Ok(())
                } else {
                    Err("the typed path did not reach the open panel's directory".into())
                }
            },
            |panel| {
                let shown = panel
                    .directoryURL()
                    .as_deref()
                    .and_then(url_path_string)
                    .ok_or_else(|| "the save panel does not show a directory".to_owned())?;
                if !same_path(&shown, directory) {
                    return Err("the typed path did not reach the save panel's directory".into());
                }
                if let Some(want) = save_name {
                    let got = panel.nameFieldStringValue().to_string();
                    if got != want {
                        return Err(
                            "the typed name did not reach the save panel's name field".into()
                        );
                    }
                }
                Ok(())
            },
        )
    })?
}

fn wait_closed(panel: PanelRef) -> Result<(), String> {
    let deadline = Instant::now() + PANEL_TIMEOUT;
    loop {
        let state = on_main(find_panel)?;
        match state {
            None => return Ok(()),
            Some(current) if current.number != panel.number => return Ok(()),
            Some(_) if Instant::now() >= deadline => {
                return Err("the file panel did not close after the path was accepted".into());
            }
            Some(_) => thread::sleep(Duration::from_millis(80)),
        }
    }
}

fn file_root_argument(args: &[std::ffi::OsString]) -> Result<Option<PathBuf>, String> {
    let mut root = None;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        let value = if arg == FILE_ROOT_ARG {
            index += 1;
            args.get(index)
                .ok_or_else(|| format!("{FILE_ROOT_ARG} needs a scratch directory"))?
        } else if let Some(value) = arg
            .to_str()
            .and_then(|arg| arg.strip_prefix(&format!("{FILE_ROOT_ARG}=")))
        {
            std::ffi::OsStr::new(value)
        } else {
            index += 1;
            continue;
        };
        let value = PathBuf::from(value);
        if let Some(existing) = &root {
            if existing != &value {
                return Err(format!(
                    "{FILE_ROOT_ARG} names two different scratch directories"
                ));
            }
        } else {
            root = Some(value);
        }
        index += 1;
    }
    Ok(root)
}

fn scratch_root() -> Result<PathBuf, String> {
    let args: Vec<_> = std::env::args_os().collect();
    let argument = file_root_argument(&args)?;
    let environment = std::env::var_os(FILE_ROOT_ENV).map(PathBuf::from);
    match (argument, environment) {
        (Some(argument), Some(environment)) if argument != environment => Err(format!(
            "{FILE_ROOT_ARG} and {FILE_ROOT_ENV} name different scratch directories"
        )),
        (Some(root), _) | (None, Some(root)) => Ok(root),
        (None, None) => Err(format!(
            "file panels are disabled: pass {FILE_ROOT_ARG}=<scratch directory> outside the recipe"
        )),
    }
}

/// Chooses `path` in the process's one currently visible open/save panel.
///
/// Open and save panels receive the whole canonical target in Go to folder;
/// AppKit splits a save path into its directory and name field. Every path
/// component is inside the canonical scratch root.
pub(crate) fn choose(path: &Path) -> Result<(), String> {
    let root = scratch_root()?;
    let target = confined_file_panel_path(&root, path)?;
    let panel =
        on_main(find_panel)?.ok_or_else(|| "no file panel shows in this application".to_owned())?;

    let (typed_path, directory, save_name) = match panel.kind {
        PanelKind::Open => {
            if !target.exists() {
                return Err("the open-panel path does not exist".into());
            }
            let directory = target
                .parent()
                .ok_or_else(|| "the open-panel path has no parent".to_owned())?
                .to_path_buf();
            (target.clone(), directory, None)
        }
        PanelKind::Save => {
            let directory = target
                .parent()
                .ok_or_else(|| "the save-panel path has no parent".to_owned())?
                .to_path_buf();
            let name = target
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| "the save-panel path has no UTF-8 file name".to_owned())?
                .to_owned();
            if !directory.is_dir() {
                return Err("the save-panel parent directory does not exist".into());
            }
            (target.clone(), directory, Some(name))
        }
    };

    activate_panel(panel)?;
    // A sheet's remote content takes a moment after key status before its
    // keyboard shortcuts reach the panel content.
    thread::sleep(Duration::from_millis(500));
    goto_folder()?;
    thread::sleep(Duration::from_millis(450));
    type_text(&typed_path.to_string_lossy())?;
    press_return()?;
    thread::sleep(Duration::from_millis(800));
    verify_panel(panel, &directory, save_name.as_deref())?;
    // Closing the Go-to-folder editor can hand key status back to the
    // parent window. Put it back on the panel so the accepting Return is
    // the panel's own default action, not a key press in the app behind it.
    activate_panel(panel)?;
    press_return()?;
    wait_closed(panel)
}

#[cfg(test)]
mod tests {
    use super::scratch_root;
    use nsh_agent_actions::confined_file_panel_path;
    use std::path::Path;

    #[test]
    fn scratch_confined_paths_reject_escape_and_resolve_save_children() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("agent-file-root-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let inside = confined_file_panel_path(&root, &root.join("new.txt")).unwrap();
        assert!(inside.starts_with(root.canonicalize().unwrap()));
        for bad in ["/etc/passwd", &format!("{}/../outside", root.display())] {
            assert!(
                confined_file_panel_path(&root, Path::new(bad)).is_err(),
                "{bad}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_scratch_root_comes_from_the_process_command_line() {
        use std::ffi::OsString;
        let root = OsString::from("/tmp/scratch");
        for args in [
            vec![
                OsString::from("app"),
                OsString::from(super::FILE_ROOT_ARG),
                root.clone(),
            ],
            vec![
                OsString::from("app"),
                OsString::from(format!(
                    "{}={}",
                    super::FILE_ROOT_ARG,
                    root.to_string_lossy()
                )),
            ],
        ] {
            assert_eq!(
                super::file_root_argument(&args).unwrap(),
                Some(std::path::PathBuf::from(&root))
            );
        }
        assert!(
            super::file_root_argument(&[
                OsString::from("app"),
                OsString::from(super::FILE_ROOT_ARG)
            ])
            .is_err()
        );
    }

    #[test]
    fn file_panel_paths_need_an_out_of_band_root() {
        if std::env::var_os(super::FILE_ROOT_ENV).is_none() {
            assert!(scratch_root().is_err());
        }
    }
}
