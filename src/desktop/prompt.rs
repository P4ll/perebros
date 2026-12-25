use std::cell::RefCell;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSButton, NSPanel, NSTextField, NSWindowStyleMask,
};
use objc2_foundation::{NSObject, NSPoint, NSRect, NSSize, NSString, ns_string};
use tokio::sync::oneshot;

struct Prompt {
    panel: Retained<NSPanel>,
    _target: Retained<PromptTarget>,
    response: Option<oneshot::Sender<bool>>,
}

thread_local! {
    static PROMPT: RefCell<Option<Prompt>> = const { RefCell::new(None) };
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. AppKit calls these on the main thread.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    struct PromptTarget;

    impl PromptTarget {
        #[unsafe(method(approve:))]
        fn approve(&self, _sender: &NSButton) {
            let _target = self.retain();
            dismiss(true);
        }

        #[unsafe(method(cancel:))]
        fn cancel(&self, _sender: &NSButton) {
            let _target = self.retain();
            dismiss(false);
        }
    }
);

fn dismiss(approved: bool) {
    if let Some(prompt) = PROMPT.take() {
        prompt.panel.orderOut(None);
        if let Some(response) = prompt.response {
            let _ = response.send(approved);
        }
    }
}

pub(super) fn cancel() {
    dismiss(false);
}

pub(super) async fn ask(message: String) -> bool {
    struct Pending(oneshot::Receiver<bool>);
    impl Drop for Pending {
        fn drop(&mut self) {
            self.0.close();
            DispatchQueue::main().exec_async(|| {
                if PROMPT.with_borrow(|p| {
                    p.as_ref()
                        .and_then(|p| p.response.as_ref())
                        .is_some_and(oneshot::Sender::is_closed)
                }) {
                    cancel();
                }
            });
        }
    }
    let (response, answer) = oneshot::channel();
    let mut pending = Pending(answer);
    DispatchQueue::main().exec_async(move || {
        if !response.is_closed() {
            present("Join Android Wi-Fi Direct?", &message, Some(response));
        }
    });
    (&mut pending.0).await.unwrap_or(false)
}

pub(super) fn warn(title: &'static str, message: String) {
    DispatchQueue::main().exec_async(move || present(title, &message, None));
}

fn present(title: &str, message: &str, response: Option<oneshot::Sender<bool>>) {
    let mtm = MainThreadMarker::new().unwrap();
    if !super::menu::active(mtm) {
        return;
    }
    cancel();

    // SAFETY: The target has no ivars and uses NSObject's initializer.
    let target: Retained<PromptTarget> = unsafe { msg_send![mtm.alloc::<PromptTarget>(), init] };
    let panel = message_panel(mtm, title, message);
    add_buttons(mtm, &panel, &target, response.is_some());
    PROMPT.replace(Some(Prompt {
        panel: panel.clone(),
        _target: target,
        response,
    }));
    #[allow(deprecated)] // An accessory app needs to bring the requested panel forward.
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    panel.center();
    panel.makeKeyAndOrderFront(None);
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

fn message_panel(mtm: MainThreadMarker, title: &str, message: &str) -> Retained<NSPanel> {
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        rect(0.0, 0.0, 440.0, 184.0),
        NSWindowStyleMask::Titled,
        NSBackingStoreType::Buffered,
        false,
    );
    panel.setTitle(&NSString::from_str(title));
    panel.setHidesOnDeactivate(false);
    let content = panel.contentView().unwrap();
    let label = NSTextField::wrappingLabelWithString(&NSString::from_str(message), mtm);
    label.setFrame(rect(20.0, 51.0, 400.0, 113.0));
    content.addSubview(&label);
    panel
}

fn add_buttons(mtm: MainThreadMarker, panel: &NSPanel, target: &PromptTarget, confirm: bool) {
    let content = panel.contentView().unwrap();
    // SAFETY: Both actions take an NSButton, and Prompt retains their target.
    let cancel_button = |title| unsafe {
        NSButton::buttonWithTitle_target_action(title, Some(target), Some(sel!(cancel:)), mtm)
    };
    let cancel = cancel_button(if confirm {
        ns_string!("Cancel")
    } else {
        ns_string!("OK")
    });
    if confirm {
        cancel.setKeyEquivalent(ns_string!("\u{1b}"));
        cancel.setFrame(rect(247.0, 12.0, 86.0, 32.0));
        // SAFETY: Same target lifetime and signature as the Cancel action above.
        let join = unsafe {
            NSButton::buttonWithTitle_target_action(
                ns_string!("Join Wi-Fi"),
                Some(target),
                Some(sel!(approve:)),
                mtm,
            )
        };
        join.setFrame(rect(334.0, 12.0, 86.0, 32.0));
        content.addSubview(&join);
    } else {
        cancel.setKeyEquivalent(ns_string!("\r"));
        cancel.setFrame(rect(334.0, 12.0, 86.0, 32.0));
    }
    content.addSubview(&cancel);
}
