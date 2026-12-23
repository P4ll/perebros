use std::path::PathBuf;
use std::sync::OnceLock;

use block2::RcBlock;
use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::rc::{Retained, autoreleasepool};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, Message, available, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventModifierFlags, NSEventType,
    NSImage, NSMenu, NSMenuItem, NSModalResponseOK, NSOpenPanel, NSPasteboard,
    NSPasteboardTypeString, NSStatusBar, NSVariableStatusItemLength, NSWorkspace,
};
use objc2_foundation::{NSObject, NSPoint, NSString, NSURL, ns_string};

// A shutdown before AppKit starts claims the slot with None instead of losing the request.
struct Menu {
    menu: Retained<NSMenu>,
    target: Retained<MenuTarget>,
}

static MENU: OnceLock<Option<MainThreadBound<Menu>>> = OnceLock::new();

struct Actions {
    desktop: Retained<NSURL>,
    phone: Retained<NSString>,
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
            panel.setPrompt(Some(ns_string!("Поделиться")));
            panel.setMessage(Some(ns_string!("Выберите файлы для передачи на телефон")));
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
            let board = NSPasteboard::generalPasteboard();
            board.clearContents();
            if !board.setString_forType(&self.ivars().phone, unsafe { NSPasteboardTypeString }) {
                eprintln!("Не удалось скопировать ссылку");
            }
        }

        #[unsafe(method(openDesktop:))]
        fn open_desktop(&self, _sender: &NSMenuItem) {
            if !NSWorkspace::sharedWorkspace().openURL(&self.ivars().desktop) {
                eprintln!("Не удалось открыть страницу в браузере");
            }
        }

        #[unsafe(method(openInbox:))]
        fn open_inbox(&self, _sender: &NSMenuItem) {
            if !crate::infrastructure::storage::inbox().ok().and_then(NSURL::from_directory_path).is_some_and(|url| NSWorkspace::sharedWorkspace().openURL(&url))
            {
                eprintln!("Не удалось открыть папку с полученными файлами");
            }
        }

        #[unsafe(method(stopSharing:))]
        fn stop_sharing(&self, _sender: &NSMenuItem) {
            (self.ivars().stop)();
        }
    }
);

pub(super) fn run(
    desktop_url: &str,
    phone_url: &str,
    share: impl Fn(Vec<PathBuf>) + 'static,
    stop: impl Fn() + 'static,
) {
    autoreleasepool(|_| {
        let mtm = MainThreadMarker::new().expect("AppKit requires the main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        let status =
            NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        let button = status.button(mtm).unwrap();
        let name = ns_string!("Переброс");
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

        let target = MenuTarget::alloc(mtm).set_ivars(Actions {
            desktop: NSURL::URLWithString(&NSString::from_str(desktop_url)).unwrap(),
            phone: NSString::from_str(phone_url),
            share: Box::new(share),
            stop: Box::new(stop),
        });
        // SAFETY: NSObject's init takes no arguments and returns the initialized instance.
        let target: Retained<MenuTarget> = unsafe { msg_send![super(target), init] };
        let menu = NSMenu::new(mtm);
        // SAFETY: All selectors below accept an NSMenuItem and target lives through app.run().
        let add = |title: &NSString, action| unsafe {
            menu.addItemWithTitle_action_keyEquivalent(title, Some(action), ns_string!(""))
                .setTarget(Some(&target));
        };
        add(ns_string!("Выбрать файлы…"), sel!(chooseFiles:));
        menu.addItem(&super::qr::qr_item(mtm, phone_url));
        add(
            ns_string!("Скопировать ссылку для телефона"),
            sel!(copyPhoneURL:),
        );
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add(ns_string!("Открыть в браузере"), sel!(openDesktop:));
        add(
            ns_string!("Открыть папку с полученными файлами"),
            sel!(openInbox:),
        );
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add(ns_string!("Остановить «Переброс»"), sel!(stopSharing:));
        status.setMenu(Some(&menu));
        if MENU
            .set(Some(MainThreadBound::new(Menu { menu, target }, mtm)))
            .is_ok()
        {
            app.run();
        }
    });
}

pub(crate) fn choose() {
    DispatchQueue::main().exec_async(|| {
        if let Some(Some(menu)) = MENU.get() {
            menu.get(MainThreadMarker::new().unwrap())
                .target
                .choose_files(sel!(chooseFiles:), None);
        }
    });
}

pub(crate) fn quit() {
    let Some(menu) = MENU.get_or_init(|| None) else {
        return;
    };
    DispatchQueue::main().exec_async(move || {
        let mtm = MainThreadMarker::new().unwrap();
        menu.get(mtm).menu.cancelTrackingWithoutAnimation();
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
