use std::cell::{OnceCell, RefCell};
use std::time::Duration;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, extern_class, extern_methods,
    msg_send,
};
use objc2_foundation::{NSBundle, NSObject, ns_string};
use tokio::sync::oneshot;

#[link(name = "CoreLocation", kind = "framework")]
unsafe extern "C" {}

extern_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct CLLocationManager;
);

impl CLLocationManager {
    extern_methods!(
        #[unsafe(method(new))]
        #[unsafe(method_family = new)]
        fn new(mtm: MainThreadMarker) -> Retained<Self>;

        #[unsafe(method(authorizationStatus))]
        #[unsafe(method_family = none)]
        fn authorization_status(&self) -> i32;

        #[unsafe(method(setDelegate:))]
        #[unsafe(method_family = none)]
        fn set_delegate(&self, delegate: &LocationDelegate);

        #[unsafe(method(requestWhenInUseAuthorization))]
        #[unsafe(method_family = none)]
        fn request_when_in_use(&self);
    );
}

const NOT_DETERMINED: i32 = 0;
const AUTHORIZED_ALWAYS: i32 = 3;
const AUTHORIZED_WHEN_IN_USE: i32 = 4;

fn granted(status: i32) -> bool {
    matches!(status, AUTHORIZED_ALWAYS | AUTHORIZED_WHEN_IN_USE)
}

type Pending = RefCell<Option<oneshot::Sender<bool>>>;

define_class!(
    // SAFETY: NSObject permits subclassing. The manager is created and used on the main run loop.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Pending]
    struct LocationDelegate;

    impl LocationDelegate {
        #[unsafe(method(locationManagerDidChangeAuthorization:))]
        fn authorization_changed(&self, manager: &CLLocationManager) {
            let status = manager.authorization_status();
            if status != NOT_DETERMINED && let Some(response) = self.ivars().take() {
                let _ = response.send(granted(status));
            }
        }
    }
);

thread_local! {
    static LOCATION: OnceCell<(Retained<CLLocationManager>, Retained<LocationDelegate>)> = const { OnceCell::new() };
}

pub(super) async fn authorized() -> bool {
    let (response, answer) = oneshot::channel();
    DispatchQueue::main().exec_async(move || {
        let mtm = MainThreadMarker::new().unwrap();
        if response.is_closed() || !super::menu::active(mtm) {
            return;
        }
        let manager = LOCATION.with(|location| {
            let (manager, delegate) = location.get_or_init(|| {
                let manager = CLLocationManager::new(mtm);
                let delegate = LocationDelegate::alloc(mtm).set_ivars(Pending::default());
                // SAFETY: NSObject's initializer initializes the already-allocated delegate.
                let delegate: Retained<LocationDelegate> =
                    unsafe { msg_send![super(delegate), init] };
                manager.set_delegate(&delegate);
                (manager, delegate)
            });
            let status = manager.authorization_status();
            if status != NOT_DETERMINED {
                let _ = response.send(granted(status));
                return None;
            }
            // An unbundled CLI has no purpose string; requesting from it may never resolve.
            NSBundle::mainBundle()
                .objectForInfoDictionaryKey(ns_string!("NSLocationWhenInUseUsageDescription"))?;
            delegate.ivars().replace(Some(response));
            Some(manager.clone())
        });
        if let Some(manager) = manager {
            manager.request_when_in_use();
        }
    });
    matches!(
        tokio::time::timeout(Duration::from_secs(45), answer).await,
        Ok(Ok(true))
    )
}
