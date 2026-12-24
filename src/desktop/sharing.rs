use std::path::PathBuf;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, available, define_class, msg_send, sel};
#[allow(deprecated)] // Finder Services can still supply the legacy array of file paths.
use objc2_app_kit::NSFilenamesPboardType;
use objc2_app_kit::{
    NSApplication, NSButton, NSCellImagePosition, NSDragOperation, NSDraggingDestination,
    NSDraggingInfo, NSImage, NSModalResponseOK, NSOpenPanel, NSPasteboard, NSPasteboardTypeFileURL,
    NSPasteboardTypeString, NSPasteboardTypeURL, NSStatusBar, NSStatusItem,
};
use objc2_foundation::{NSArray, NSPoint, NSRect, NSSize, NSString, NSURL, ns_string};

pub(super) fn choose_files(
    mtm: MainThreadMarker,
    recipient: Option<&str>,
    send: impl Fn(Vec<PathBuf>) + 'static,
) {
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setAllowsMultipleSelection(true);
    panel.setCanChooseDirectories(true);
    panel.setTreatsFilePackagesAsDirectories(true);
    panel.setPrompt(Some(ns_string!("Share")));
    let message = match recipient {
        Some(recipient) => format!("Choose files or folders to send to {recipient}."),
        None => "Choose files or folders to share with anyone with the link.".into(),
    };
    panel.setMessage(Some(&NSString::from_str(&message)));
    #[allow(deprecated)] // Bring an unbundled accessory app to the front only on request.
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);

    // A modeless picker leaves the main run loop free to handle server shutdown.
    let selection = panel.clone();
    panel.beginWithCompletionHandler(&RcBlock::new(move |response| {
        if response == NSModalResponseOK {
            let paths = selection.URLs().iter().map(|url| file_path(&url)).collect();
            match paths {
                Some(paths) => send(paths),
                None => super::prompt::warn(
                    "Could Not Share Files",
                    "Select local files or folders.".into(),
                ),
            }
        }
    }));
}

pub(super) fn clipboard_text(board: &NSPasteboard) -> Result<String, &'static str> {
    // SAFETY: AppKit exports these immutable pasteboard type constants.
    let text = unsafe {
        board
            .stringForType(NSPasteboardTypeString)
            .or_else(|| board.stringForType(NSPasteboardTypeURL))
    }
    .map(|text| text.to_string());
    let Some(text) = text.filter(|text| !text.trim().is_empty()) else {
        return Err("Copy text or a link to the clipboard first.");
    };
    if text.len() > crate::application::MAX_TEXT {
        return Err("Clipboard text is too large to send (maximum 64 KiB).");
    }
    Ok(text)
}

pub(super) fn widget_text(board: &NSPasteboard) -> Option<String> {
    // Password managers use this marker to keep secrets out of clipboard tools.
    let revision = board.changeCount();
    let concealed = ns_string!("org.nspasteboard.ConcealedType");
    if board.types()?.iter().any(|kind| &*kind == concealed) {
        return None;
    }
    clipboard_text(board)
        .ok()
        .filter(|_| board.changeCount() == revision)
}

fn file_path(url: &NSURL) -> Option<PathBuf> {
    if !url.isFileURL()
        || url
            .host()
            .as_deref()
            .is_some_and(|host| host.length() != 0 && host != ns_string!("localhost"))
    {
        return None;
    }
    url.to_file_path().filter(|path| path.is_absolute())
}

#[allow(deprecated)] // Finder Services can still supply the legacy array of file paths.
pub(super) fn pasteboard_paths(board: &NSPasteboard) -> Option<Vec<PathBuf>> {
    // SAFETY: The pasteboard type constants are immutable AppKit strings.
    let paths: Vec<PathBuf> = unsafe {
        if let Some(items) = board.pasteboardItems()
            && items
                .iter()
                .any(|item| item.stringForType(NSPasteboardTypeFileURL).is_some())
        {
            items
                .iter()
                .map(|item| {
                    let value = item.stringForType(NSPasteboardTypeFileURL)?;
                    file_path(NSURL::URLWithString(&value)?.as_ref())
                })
                .collect::<Option<_>>()?
        } else {
            board
                .propertyListForType(NSFilenamesPboardType)?
                .downcast::<NSArray>()
                .ok()?
                .iter()
                .map(|item| {
                    let path = item.downcast_ref::<NSString>()?.to_string();
                    let absolute = !path.contains('\0') && path.starts_with('/');
                    absolute.then(|| PathBuf::from(path))
                })
                .collect::<Option<_>>()?
        }
    };
    (!paths.is_empty()).then_some(paths)
}

define_class!(
    // SAFETY: Uses NSButton's designated initializer; AppKit dispatches drags on main.
    #[unsafe(super = NSButton)]
    #[thread_kind = MainThreadOnly]
    struct DropButton;

    unsafe impl NSObjectProtocol for DropButton {}

    unsafe impl NSDraggingDestination for DropButton {
        #[allow(non_snake_case)]
        #[unsafe(method(draggingEntered:))]
        fn draggingEntered(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            if sender
                .draggingSourceOperationMask()
                .contains(NSDragOperation::Copy)
                && pasteboard_paths(&sender.draggingPasteboard()).is_some()
            {
                self.highlight(true);
                NSDragOperation::Copy
            } else {
                NSDragOperation::None
            }
        }

        #[allow(non_snake_case)]
        #[unsafe(method(draggingExited:))]
        fn draggingExited(&self, _sender: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            self.highlight(false);
        }

        #[allow(non_snake_case)]
        #[unsafe(method(performDragOperation:))]
        fn performDragOperation(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            self.highlight(false);
            pasteboard_paths(&sender.draggingPasteboard())
                .is_some_and(|paths| super::menu::offer_paths(self.mtm(), paths))
        }
    }
);

// shortcut: AppKit cannot replace the stock status button; drop the custom view if it exposes drag callbacks.
#[allow(deprecated)]
pub(super) fn status_item(mtm: MainThreadMarker, target: &AnyObject) -> Retained<NSStatusItem> {
    let bar = NSStatusBar::systemStatusBar();
    let name = ns_string!("Perebros");
    let icon = if available!(macos = 11.0) {
        NSImage::imageWithSystemSymbolName_accessibilityDescription(
            ns_string!("arrow.left.arrow.right"),
            Some(name),
        )
    } else {
        None
    };
    let width = if icon.is_some() { 30.0 } else { 80.0 };
    let status = bar.statusItemWithLength(width);
    let bounds = NSRect::new(NSPoint::ZERO, NSSize::new(width, bar.thickness()));
    // SAFETY: NSButton's designated initializer returns the initialized instance.
    let button: Retained<DropButton> =
        unsafe { msg_send![mtm.alloc::<DropButton>(), initWithFrame: bounds] };
    button.setBordered(false);
    button.setTitle(name);
    button.setToolTip(Some(ns_string!(
        "Perebros — drop files or folders to share"
    )));
    if let Some(icon) = icon {
        button.setImage(Some(&icon));
        button.setImagePosition(NSCellImagePosition::ImageOnly);
    }
    // SAFETY: AppKit retains the view via the status item; the menu owns its action target.
    unsafe {
        button.setTarget(Some(target));
        button.setAction(Some(sel!(showStatusMenu:)));
        button.registerForDraggedTypes(&NSArray::from_slice(&[
            NSPasteboardTypeFileURL,
            NSFilenamesPboardType,
        ]));
    }
    status.setView(Some(&button));
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_app_kit::{NSPasteboardItem, NSPasteboardWriting};

    #[test]
    fn extracts_dropped_file_and_folder_in_selection_order() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        let local = "file:///tmp/folder/";
        for (last, expected) in [
            (
                local,
                Some(vec!["/tmp/a b.txt".into(), "/tmp/folder".into()]),
            ),
            ("file://example.test/tmp/folder/", None),
            ("https://example.test/folder/", None),
        ] {
            board.clearContents();
            let items = ["file:///tmp/a%20b.txt", last].map(|url| {
                let item = NSPasteboardItem::new();
                assert!(item.setString_forType(&NSString::from_str(url), unsafe {
                    NSPasteboardTypeFileURL
                }));
                item
            });
            assert!(
                board.writeObjects(&NSArray::from_slice(&items.each_ref().map(|item| {
                    ProtocolObject::from_ref::<NSPasteboardItem>(item)
                        as &ProtocolObject<dyn NSPasteboardWriting>
                })))
            );
            assert_eq!(pasteboard_paths(&board), expected, "{last}");
        }
    }

    #[test]
    #[allow(deprecated)]
    fn reads_legacy_finder_selection_and_rejects_a_malformed_batch() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        for path in ["/tmp/second", "relative", "https://example.test/"] {
            let paths = NSArray::from_slice(&[ns_string!("/tmp/first"), &NSString::from_str(path)]);
            board.clearContents();
            assert!(unsafe { board.setPropertyList_forType(&paths, NSFilenamesPboardType) });
            assert_eq!(
                pasteboard_paths(&board),
                (path == "/tmp/second").then(|| vec!["/tmp/first".into(), path.into()])
            );
        }
    }

    #[test]
    fn widget_skips_concealed_text_even_if_plain_text_is_also_available() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        board.clearContents();
        assert!(board.setString_forType(ns_string!("test"), unsafe { NSPasteboardTypeString }));
        assert_eq!(widget_text(&board).as_deref(), Some("test"));
        assert!(board.setString_forType(
            ns_string!("1"),
            ns_string!("org.nspasteboard.ConcealedType")
        ));
        assert!(widget_text(&board).is_none());
    }

    #[test]
    fn clipboard_preserves_text_and_url_but_rejects_empty_and_oversize() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        assert!(clipboard_text(&board).is_err());
        let large = "é".repeat(crate::application::MAX_TEXT / 2);
        for (text, kind, expected) in [
            (" \nhello\n", unsafe { NSPasteboardTypeString }, true),
            (
                "https://example.test/",
                unsafe { NSPasteboardTypeURL },
                true,
            ),
            (" \n", unsafe { NSPasteboardTypeString }, false),
            (large.as_str(), unsafe { NSPasteboardTypeString }, true),
            (
                &format!("{large}a"),
                unsafe { NSPasteboardTypeString },
                false,
            ),
        ] {
            board.clearContents();
            assert!(board.setString_forType(&NSString::from_str(text), kind));
            assert_eq!(
                clipboard_text(&board).ok().as_deref(),
                expected.then_some(text)
            );
        }
    }
}
