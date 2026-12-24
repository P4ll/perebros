use block2::{DynBlock, RcBlock};
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, define_class, msg_send};
use objc2_foundation::{NSBundle, NSError, NSObject, NSString, ns_string};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
    UNNotificationDefaultActionIdentifier, UNNotificationPresentationOptions,
    UNNotificationRequest, UNNotificationResponse, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};

const INBOX: &str = "perebros.received-files";

pub(super) struct InboxNotifications {
    center: Retained<UNUserNotificationCenter>,
    _delegate: Retained<InboxDelegate>,
}

impl InboxNotifications {
    pub(super) fn new() -> Option<Self> {
        let bundle = NSBundle::mainBundle();
        // UserNotifications throws for command-line launches without an app bundle.
        if bundle.bundleIdentifier().is_none()
            || bundle.bundleURL().pathExtension().as_deref() != Some(ns_string!("app"))
        {
            return None;
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        // SAFETY: InboxDelegate has no ivars and inherits NSObject's initializer.
        let delegate: Retained<InboxDelegate> = unsafe { msg_send![InboxDelegate::alloc(), init] };
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        Some(Self {
            center,
            _delegate: delegate,
        })
    }

    pub(super) fn received(&self) {
        self.center
            .requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert,
                &RcBlock::new(|granted: objc2::runtime::Bool, error: *mut NSError| {
                    if granted.as_bool() {
                        let center = UNUserNotificationCenter::currentNotificationCenter();
                        let content = UNMutableNotificationContent::new();
                        // Do not put remote filenames, sender names, or clipboard contents on the lock screen.
                        content.setTitle(ns_string!("Files Received"));
                        content.setBody(ns_string!("Open Received Files in Finder."));
                        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
                            &NSString::from_str(INBOX),
                            &content,
                            None,
                        );
                        center.addNotificationRequest_withCompletionHandler(
                            &request,
                            Some(&RcBlock::new(|error: *mut NSError| {
                                if !error.is_null() {
                                    eprintln!("Could not show the received files notification.");
                                }
                            })),
                        );
                    } else if !error.is_null() {
                        eprintln!("Could not request permission for Perebros notifications.");
                    }
                }),
            );
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. This delegate has no mutable state.
    #[unsafe(super = NSObject)]
    struct InboxDelegate;

    unsafe impl NSObjectProtocol for InboxDelegate {}

    unsafe impl UNUserNotificationCenterDelegate for InboxDelegate {
        #[allow(non_snake_case)]
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn userNotificationCenter_willPresentNotification_withCompletionHandler(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            complete: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            complete
                .call((UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List,));
        }

        #[allow(non_snake_case)]
        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn userNotificationCenter_didReceiveNotificationResponse_withCompletionHandler(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            complete: &DynBlock<dyn Fn()>,
        ) {
            // SAFETY: UserNotifications exports an immutable NSString constant.
            let open =
                unsafe { &*response.actionIdentifier() == UNNotificationDefaultActionIdentifier };
            if open && response.notification().request().identifier().to_string() == INBOX {
                DispatchQueue::main().exec_async(super::menu::open_inbox);
            }
            complete.call(());
        }
    }
);

#[cfg(test)]
mod tests {
    #[test]
    fn command_line_build_does_not_open_notification_center() {
        assert!(super::InboxNotifications::new().is_none());
    }
}
