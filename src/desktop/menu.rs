mod recipients;

use crate::application::{ClipboardAccess, Session, State};
use recipients::RecipientAction;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use tokio::runtime::Handle;
use tokio::sync::watch;

use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::Sel;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSButton, NSEvent, NSEventModifierFlags,
    NSEventType, NSMenu, NSMenuItem, NSPasteboard, NSPasteboardTypeString, NSStatusItem,
    NSWorkspace,
};
use objc2_foundation::{NSObject, NSPoint, NSString, NSURL, ns_string};

use super::{notifications, prompt, sharing};

struct Offer {
    menu: Retained<NSMenu>,
    paths: Vec<PathBuf>,
}

struct Menu {
    menu: Retained<NSMenu>,
    status: Retained<NSStatusItem>,
    target: Retained<MenuTarget>,
    connection: Retained<NSMenuItem>,
    qr: Retained<NSMenuItem>,
    android: Retained<NSMenuItem>,
    copy: Retained<NSMenuItem>,
    recipients: Retained<NSMenu>,
    clipboard: Retained<NSMenu>,
    clipboard_readers: Retained<NSMenu>,
    pending: RefCell<Option<Offer>>,
    notifications: Option<notifications::InboxNotifications>,
    notified_count: Cell<u64>,
    displayed_url: RefCell<Option<String>>,
    active: Cell<bool>,
}

// A shutdown before AppKit starts claims the slot with None instead of losing the request.
static MENU: OnceLock<Option<MainThreadBound<Menu>>> = OnceLock::new();

struct Actions {
    desktop: Retained<NSURL>,
    android: Retained<NSURL>,
    states: watch::Receiver<State>,
    session: Arc<Session>,
    runtime: Handle,
    access: Option<Arc<dyn ClipboardAccess>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. AppKit sends actions on the main thread.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Actions]
    struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(showStatusMenu:))]
        fn show_status_menu(&self, _sender: &NSButton) {
            let Some(menu) = current(self.mtm()) else { return };
            let devices = self.ivars().session.devices();
            self.populate(&menu.recipients, &devices, RecipientAction::ChooseFiles);
            self.populate(&menu.clipboard, &devices, RecipientAction::SendClipboard);
            self.populate(&menu.clipboard_readers, &devices, RecipientAction::AllowClipboard);
            #[allow(deprecated)] // The custom drop-enabled button owns status-item tracking.
            menu.status.popUpStatusItemMenu(&menu.menu);
        }

        #[unsafe(method(chooseFiles:))]
        fn choose_files(&self, _sender: &NSMenuItem) {
            self.choose_for(None);
        }

        #[unsafe(method(chooseForDevice:))]
        fn choose_for_device(&self, sender: &NSMenuItem) {
            if let Some(Some(id)) = destination(sender) {
                self.choose_for(Some(id));
            }
        }

        #[unsafe(method(toggleClipboard:))]
        fn toggle_clipboard(&self, sender: &NSMenuItem) {
            if let Some(Some(id)) = destination(sender)
                && let Some(access) = &self.ivars().access
                && let Err(error) = access.toggle_clipboard(&id)
            {
                prompt::warn("Could Not Change Clipboard Access", error.to_string());
            }
        }

        #[unsafe(method(sendClipboard:))]
        fn send_clipboard(&self, sender: &NSMenuItem) {
            let Some(target) = destination(sender) else { return };
            let result = sharing::clipboard_text(&NSPasteboard::generalPasteboard())
                .map_err(str::to_owned)
                .and_then(|text| self.ivars().session.send_text(text, target).map_err(|err| err.to_string()));
            if let Err(error) = result {
                prompt::warn("Could Not Send Clipboard", error);
            }
        }

        #[unsafe(method(sendDroppedFiles:))]
        fn send_dropped_files(&self, sender: &NSMenuItem) {
            let Some(target) = destination(sender) else { return };
            if let Some(menu) = current(self.mtm())
                && let Some(offer) = menu.pending.take()
            {
                self.share(offer.paths, target);
            }
        }

        #[unsafe(method(sendToPerebros:userData:error:))]
        fn finder_service(&self, board: &NSPasteboard, _data: Option<&NSString>, error: *mut *const NSString) {
            let problem = if let Some(paths) = sharing::pasteboard_paths(board) {
                if offer_paths(self.mtm(), paths) {
                    return;
                }
                ns_string!("Finish choosing a recipient for the current selection first.")
            } else {
                ns_string!("Select local files or folders to send with Perebros.")
            };
            if !error.is_null() {
                // SAFETY: Services passes a writable out-parameter; the string has static lifetime.
                unsafe { error.write(problem) };
            }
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
            open_inbox();
        }

        #[unsafe(method(stopSharing:))]
        fn stop_sharing(&self, _sender: &NSMenuItem) {
            self.ivars().session.stop();
        }
    }
);

impl MenuTarget {
    fn choose_for(&self, target: Option<String>) {
        let recipient = if let Some(id) = &target {
            let name = self
                .ivars()
                .session
                .state()
                .device_name(id)
                .map(str::to_owned);
            if name.is_none() {
                prompt::warn("Could Not Share Files", "Paired device not found.".into());
                return;
            }
            name
        } else {
            None
        };
        let this = self.retain();
        sharing::choose_files(self.mtm(), recipient.as_deref(), move |paths| {
            if active(this.mtm()) {
                this.share(paths, target.clone());
            }
        });
    }

    fn share(&self, paths: Vec<PathBuf>, target: Option<String>) {
        let actions = self.ivars();
        let session = actions.session.clone();
        actions.runtime.spawn_blocking(move || {
            if let Err(error) = session.share_to(paths, target) {
                prompt::warn("Could Not Share Files", error.to_string());
            }
        });
    }
}

fn destination(sender: &NSMenuItem) -> Option<Option<String>> {
    let id = sender
        .representedObject()?
        .downcast::<NSString>()
        .ok()?
        .to_string();
    // Only the explicitly public menu entry carries the empty sentinel.
    Some((!id.is_empty()).then_some(id))
}

pub(super) fn open_inbox() {
    let result = crate::infrastructure::storage::inbox()
        .map_err(|error| error.to_string())
        .and_then(|folder| {
            if NSURL::from_directory_path(folder)
                .is_some_and(|url| NSWorkspace::sharedWorkspace().openURL(&url))
            {
                Ok(())
            } else {
                Err("Finder could not open the received files folder.".into())
            }
        });
    if let Err(error) = result {
        prompt::warn("Could Not Open Received Files", error);
    }
}

fn submenu(menu: &NSMenu, title: &NSString) -> Retained<NSMenu> {
    let mtm = menu.mtm();
    let item = NSMenuItem::new(mtm);
    item.setTitle(title);
    item.setEnabled(true);
    let submenu = NSMenu::new(mtm);
    submenu.setAutoenablesItems(false);
    item.setSubmenu(Some(&submenu));
    menu.addItem(&item);
    submenu
}

impl MenuTarget {
    fn item(&self, menu: &NSMenu, title: &NSString, action: Sel) -> Retained<NSMenuItem> {
        // SAFETY: All menu selectors take NSMenuItem and Menu retains this target.
        unsafe {
            let item =
                menu.addItemWithTitle_action_keyEquivalent(title, Some(action), ns_string!(""));
            item.setTarget(Some(self));
            item.setEnabled(true);
            item
        }
    }
}

impl Menu {
    fn new(mtm: MainThreadMarker, actions: Actions) -> Self {
        let target = MenuTarget::alloc(mtm).set_ivars(actions);
        // SAFETY: NSObject's init takes no arguments and returns the initialized instance.
        let target: Retained<MenuTarget> = unsafe { msg_send![super(target), init] };
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        let add = |title: &NSString, action| target.item(&menu, title, action);
        let connection = NSMenuItem::new(mtm);
        connection.setEnabled(false);
        menu.addItem(&connection);
        add(
            ns_string!("Share Files or Folders by Link…"),
            sel!(chooseFiles:),
        );
        let recipients = submenu(&menu, ns_string!("Send Files or Folders To"));
        let clipboard = submenu(&menu, ns_string!("Send Clipboard Text or Link To"));
        let clipboard_readers = submenu(&menu, ns_string!("Allow Reading Mac Clipboard"));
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
            status: sharing::status_item(mtm, &target),
            target,
            connection,
            qr,
            android,
            copy,
            recipients,
            clipboard,
            clipboard_readers,
            pending: RefCell::new(None),
            notifications: notifications::InboxNotifications::new(),
            notified_count: Cell::new(0),
            displayed_url: RefCell::new(None),
            active: Cell::new(true),
        }
    }

    fn refresh(&self, mtm: MainThreadMarker) {
        let mut previous = self.displayed_url.borrow_mut();
        let (url, connected, received) = {
            let state = self.target.ivars().states.borrow();
            let url = state.phone_url();
            (
                (url != previous.as_deref()).then(|| url.map(str::to_owned)),
                state.connected(),
                state.received_count(),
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
        if let Some(notifications) = &self.notifications
            && received > self.notified_count.replace(received)
        {
            notifications.received();
        }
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

pub(super) fn offer_paths(mtm: MainThreadMarker, paths: Vec<PathBuf>) -> bool {
    let Some(menu) = current(mtm) else {
        return false;
    };
    if menu.pending.borrow().is_some() {
        return false;
    }
    let popup = NSMenu::new(mtm);
    popup.setAutoenablesItems(false);
    menu.target.populate(
        &popup,
        &menu.target.ivars().session.devices(),
        RecipientAction::SendDroppedFiles,
    );
    let title = NSMenuItem::new(mtm);
    let count = paths.len();
    let noun = if count == 1 { "Item" } else { "Items" };
    title.setTitle(&NSString::from_str(&format!(
        "Perebros — Send {count} {noun} To"
    )));
    title.setEnabled(false);
    popup.insertItem_atIndex(&title, 0);
    menu.pending.replace(Some(Offer { menu: popup, paths }));

    // Let AppKit finish the drag or service request before starting menu tracking.
    DispatchQueue::main().exec_async(|| {
        if let Some(menu) = current(MainThreadMarker::new().unwrap()) {
            let popup = menu
                .pending
                .borrow()
                .as_ref()
                .map(|offer| offer.menu.clone());
            if let Some(popup) = popup {
                popup.popUpMenuPositioningItem_atLocation_inView(
                    None,
                    NSEvent::mouseLocation(),
                    None,
                );
                menu.pending.take();
            }
        }
    });
    true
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
    session: Arc<Session>,
    runtime: Handle,
    access: Option<Arc<dyn ClipboardAccess>>,
) {
    autoreleasepool(|_| {
        let mtm = MainThreadMarker::new().expect("AppKit requires the main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        let actions = Actions {
            access,
            desktop: NSURL::URLWithString(&NSString::from_str(desktop_url)).unwrap(),
            android: NSURL::URLWithString(&NSString::from_str(&format!("{desktop_url}#android")))
                .unwrap(),
            states: session.subscribe(),
            session,
            runtime,
        };
        let desktop = Menu::new(mtm, actions);
        if MENU.set(Some(MainThreadBound::new(desktop, mtm))).is_ok() {
            let menu = current(mtm).unwrap();
            // SAFETY: Menu retains the provider; register it before cold-launch Services events.
            unsafe { app.setServicesProvider(Some(&menu.target)) };
            menu.refresh(mtm);
            app.run();
            menu.active.set(false);
            // SAFETY: AppKit must not call the provider after shutdown.
            unsafe { app.setServicesProvider(None) };
        }
    });
}

pub(crate) fn read_clipboard() -> tokio::sync::oneshot::Receiver<Option<String>> {
    let (send, receive) = tokio::sync::oneshot::channel();
    DispatchQueue::main().exec_async(move || {
        if !send.is_closed() && active(MainThreadMarker::new().unwrap()) {
            let _ = send.send(sharing::widget_text(&NSPasteboard::generalPasteboard()));
        }
    });
    receive
}

pub(crate) fn choose(target: Option<String>) {
    DispatchQueue::main().exec_async(move || {
        if let Some(menu) = current(MainThreadMarker::new().unwrap()) {
            menu.target.choose_for(target);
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
        if let Some(offer) = menu.pending.take() {
            offer.menu.cancelTrackingWithoutAnimation();
        }
        prompt::cancel();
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
