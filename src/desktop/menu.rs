use crate::application::State;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::OnceLock;
use tokio::sync::watch;

use block2::RcBlock;
use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::rc::{Retained, autoreleasepool};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, Message, available, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventModifierFlags, NSEventType,
    NSImage, NSMenu, NSMenuItem, NSModalResponseOK, NSOpenPanel, NSPasteboard,
    NSPasteboardTypeString, NSStatusBar, NSStatusItem, NSVariableStatusItemLength, NSWorkspace,
};
use objc2_foundation::{NSObject, NSPoint, NSString, NSURL, ns_string};

struct Menu {
    menu: Retained<NSMenu>,
    target: Retained<MenuTarget>,
    connection: Retained<NSMenuItem>,
    qr: Retained<NSMenuItem>,
    android: Retained<NSMenuItem>,
    copy: Retained<NSMenuItem>,
    displayed_url: RefCell<Option<String>>,
    active: Cell<bool>,
}

// A shutdown before AppKit starts claims the slot with None instead of losing the request.
static MENU: OnceLock<Option<MainThreadBound<Menu>>> = OnceLock::new();

struct Actions {
    desktop: Retained<NSURL>,
    android: Retained<NSURL>,
    states: watch::Receiver<State>,
    share: Box<dyn Fn(Vec<PathBuf>)>,
    stop: Box<dyn Fn()>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. AppKit sends actions on the main thread.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Actions]
    struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(chooseFiles:))]
        fn choose_files(&self, _sender: Option<&NSMenuItem>) {
            let mtm = self.mtm();
            let panel = NSOpenPanel::openPanel(mtm);
            panel.setAllowsMultipleSelection(true);
            panel.setCanChooseDirectories(false);
            panel.setPrompt(Some(ns_string!("Share")));
            panel.setMessage(Some(ns_string!("Choose files to share with your phone.")));
            #[allow(deprecated)] // Bring an unbundled accessory app to the front only on request.
            NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);

            // A modeless picker leaves the main run loop free to handle server shutdown.
            let target = self.retain();
            let selection = panel.clone();
            panel.beginWithCompletionHandler(&RcBlock::new(move |response| {
                if response == NSModalResponseOK {
                    let files: Vec<_> = selection.URLs().iter()
                        .filter(|url| url.isFileURL())
                        .filter_map(|url| url.to_file_path())
                        .filter(|path| path.is_file())
                        .collect();
                    if !files.is_empty() {
                        (target.ivars().share)(files);
                    }
                }
            }));
        }

        #[unsafe(method(copyPhoneURL:))]
        fn copy_phone_url(&self, _sender: &NSMenuItem) {
            let Some(url) = self.ivars().states.borrow().phone_url().map(str::to_owned) else {
                return;
            };
            let board = NSPasteboard::generalPasteboard();
            board.clearContents();
            if !board.setString_forType(&NSString::from_str(&url), unsafe { NSPasteboardTypeString }) {
                eprintln!("Could not copy the link.");
            }
        }

        #[unsafe(method(openDesktop:))]
        fn open_desktop(&self, _sender: &NSMenuItem) {
            if !NSWorkspace::sharedWorkspace().openURL(&self.ivars().desktop) {
                eprintln!("Could not open Perebros in your browser.");
            }
        }

        #[unsafe(method(pairAndroid:))]
        fn pair_android(&self, _sender: &NSMenuItem) {
            if !NSWorkspace::sharedWorkspace().openURL(&self.ivars().android) {
                eprintln!("Could not open Android pairing in your browser.");
            }
        }

        #[unsafe(method(openInbox:))]
        fn open_inbox(&self, _sender: &NSMenuItem) {
            let folder = crate::infrastructure::storage::inbox()
                .ok()
                .and_then(NSURL::from_directory_path);
            if !folder.is_some_and(|url| NSWorkspace::sharedWorkspace().openURL(&url)) {
                eprintln!("Could not open the received files folder.");
            }
        }

        #[unsafe(method(stopSharing:))]
        fn stop_sharing(&self, _sender: &NSMenuItem) {
            (self.ivars().stop)();
        }
    }
);

impl Menu {
    fn new(mtm: MainThreadMarker, actions: Actions) -> Self {
        let target = MenuTarget::alloc(mtm).set_ivars(actions);
        // SAFETY: NSObject's init takes no arguments and returns the initialized instance.
        let target: Retained<MenuTarget> = unsafe { msg_send![super(target), init] };
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        // SAFETY: All selectors below accept an NSMenuItem and target lives through app.run().
        let add = |title: &NSString, action| unsafe {
            let item =
                menu.addItemWithTitle_action_keyEquivalent(title, Some(action), ns_string!(""));
            item.setTarget(Some(&target));
            item.setEnabled(true);
            item
        };

        let connection = NSMenuItem::new(mtm);
        connection.setEnabled(false);
        menu.addItem(&connection);
        add(ns_string!("Choose Files…"), sel!(chooseFiles:));
        let qr = NSMenuItem::new(mtm);
        qr.setTitle(ns_string!("Show Browser QR Code"));
        qr.setEnabled(true);
        qr.setHidden(true);
        menu.addItem(&qr);
        let android = add(ns_string!("Pair Android App…"), sel!(pairAndroid:));
        android.setEnabled(false);
        let copy = add(ns_string!("Copy Link for Phone"), sel!(copyPhoneURL:));
        copy.setEnabled(false);
        menu.addItem(&connection_help(mtm));
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add(ns_string!("Open in Browser"), sel!(openDesktop:));
        add(ns_string!("Open Received Files"), sel!(openInbox:));
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add(ns_string!("Quit Perebros"), sel!(stopSharing:));

        Self {
            menu,
            target,
            connection,
            qr,
            android,
            copy,
            displayed_url: RefCell::new(None),
            active: Cell::new(true),
        }
    }

    fn refresh(&self, mtm: MainThreadMarker) {
        let mut previous = self.displayed_url.borrow_mut();
        let (url, connected) = {
            let state = self.target.ivars().states.borrow();
            let url = state.phone_url();
            (
                (url != previous.as_deref()).then(|| url.map(str::to_owned)),
                state.connected(),
            )
        };

        if let Some(url) = url {
            if previous.is_some() {
                // An already-open QR must disappear as soon as its address changes.
                self.menu.cancelTrackingWithoutAnimation();
            }
            self.qr.setSubmenu(
                url.as_deref()
                    .map(|url| super::qr::qr_menu(mtm, url))
                    .as_deref(),
            );
            self.qr.setHidden(url.is_none());
            self.android.setEnabled(url.is_some());
            self.copy.setEnabled(url.is_some());
            *previous = url;
        }
        self.connection
            .setTitle(match (previous.is_some(), connected) {
                (false, _) => ns_string!("Offline — No Wi-Fi address"),
                (true, false) => ns_string!("Waiting for phone"),
                (true, true) => ns_string!("Phone connected"),
            });
    }
}

fn current(mtm: MainThreadMarker) -> Option<&'static Menu> {
    let menu = MENU.get()?.as_ref()?.get(mtm);
    menu.active.get().then_some(menu)
}

pub(super) fn active(mtm: MainThreadMarker) -> bool {
    current(mtm).is_some()
}

pub(super) fn refresh() {
    DispatchQueue::main().exec_async(|| {
        let mtm = MainThreadMarker::new().unwrap();
        if let Some(menu) = current(mtm) {
            menu.refresh(mtm);
        }
    });
}

fn status_item(mtm: MainThreadMarker) -> Retained<NSStatusItem> {
    let status = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    let button = status.button(mtm).unwrap();
    let name = ns_string!("Perebros");
    button.setToolTip(Some(name));
    if available!(macos = 11.0)
        && let Some(icon) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            ns_string!("arrow.left.arrow.right"),
            Some(name),
        )
    {
        button.setImage(Some(&icon));
    } else {
        button.setTitle(name);
    }

    status
}

fn connection_help(mtm: MainThreadMarker) -> Retained<NSMenuItem> {
    let help = NSMenuItem::new(mtm);
    help.setTitle(ns_string!("Connection Help"));
    help.setEnabled(true);
    let instructions = NSMenu::new(mtm);
    instructions.setAutoenablesItems(false);
    for line in [
        ns_string!("Connect your Mac and phone to the same Wi-Fi."),
        ns_string!("No shared Wi-Fi? Turn on your phone’s hotspot,"),
        ns_string!("then join it manually in the Mac’s Wi-Fi menu."),
        ns_string!("The paired Android app can also request optional Wi-Fi Direct."),
    ] {
        let item = NSMenuItem::new(mtm);
        item.setTitle(line);
        item.setEnabled(false);
        instructions.addItem(&item);
    }
    help.setSubmenu(Some(&instructions));
    help
}

pub(super) fn run(
    desktop_url: &str,
    states: watch::Receiver<State>,
    share: impl Fn(Vec<PathBuf>) + 'static,
    stop: impl Fn() + 'static,
) {
    autoreleasepool(|_| {
        let mtm = MainThreadMarker::new().expect("AppKit requires the main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        let status = status_item(mtm);
        let actions = Actions {
            desktop: NSURL::URLWithString(&NSString::from_str(desktop_url)).unwrap(),
            android: NSURL::URLWithString(&NSString::from_str(&format!("{desktop_url}#android")))
                .unwrap(),
            states,
            share: Box::new(share),
            stop: Box::new(stop),
        };
        let desktop = Menu::new(mtm, actions);
        status.setMenu(Some(&desktop.menu));
        desktop.refresh(mtm);
        if MENU.set(Some(MainThreadBound::new(desktop, mtm))).is_ok() {
            app.run();
            if let Some(menu) = current(mtm) {
                menu.active.set(false);
            }
        }
    });
}

pub(crate) fn choose() {
    DispatchQueue::main().exec_async(|| {
        if let Some(menu) = current(MainThreadMarker::new().unwrap()) {
            menu.target.choose_files(sel!(chooseFiles:), None);
        }
    });
}

pub(crate) fn quit() {
    let Some(menu) = MENU.get_or_init(|| None) else {
        return;
    };
    DispatchQueue::main().exec_async(move || {
        let mtm = MainThreadMarker::new().unwrap();
        let menu = menu.get(mtm);
        menu.active.set(false);
        menu.menu.cancelTrackingWithoutAnimation();
        super::prompt::cancel();
        let app = NSApplication::sharedApplication(mtm);
        app.stop(None);
        // stop: only takes effect after AppKit processes another event.
        let wake = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
            NSEventType::ApplicationDefined, NSPoint::ZERO, NSEventModifierFlags::empty(),
            0.0, 0, None, 0, 0, 0,
        ).unwrap();
        app.postEvent_atStart(&wake, true);
    });
}
