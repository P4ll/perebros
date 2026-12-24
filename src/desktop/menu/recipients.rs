use super::MenuTarget;
use objc2::{DefinedClass, MainThreadOnly, sel};
use objc2_app_kit::{NSMenu, NSMenuItem};
use objc2_foundation::{NSString, ns_string};

pub(super) enum RecipientAction {
    ChooseFiles,
    SendDroppedFiles,
    SendClipboard,
    AllowClipboard,
}

impl MenuTarget {
    pub(super) fn populate(
        &self,
        menu: &NSMenu,
        devices: &[(String, String)],
        action: RecipientAction,
    ) {
        use RecipientAction::*;
        let selector = match action {
            ChooseFiles => sel!(chooseForDevice:),
            SendDroppedFiles => sel!(sendDroppedFiles:),
            SendClipboard => sel!(sendClipboard:),
            AllowClipboard => sel!(toggleClipboard:),
        };
        menu.removeAllItems();
        if devices.is_empty() {
            let item = NSMenuItem::new(self.mtm());
            item.setTitle(ns_string!("No Paired Devices"));
            item.setEnabled(false);
            menu.addItem(&item);
        }
        for (id, name) in devices {
            let suffix = id.get(26..).unwrap_or(id);
            let title = NSString::from_str(&format!("Device: {name} ({suffix})"));
            let item = self.item(menu, &title, selector);
            // SAFETY: destination() reads the represented object as an NSString.
            unsafe { item.setRepresentedObject(Some(&NSString::from_str(id))) };
            if matches!(action, AllowClipboard)
                && self
                    .ivars()
                    .access
                    .as_ref()
                    .is_some_and(|access| access.clipboard_allowed(id))
            {
                item.setState(1);
            }
        }
        if matches!(action, SendDroppedFiles | SendClipboard) {
            menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
            let public = self.item(menu, ns_string!("Anyone with the Link (Public)"), selector);
            // SAFETY: The empty NSString denotes an explicitly public destination.
            unsafe { public.setRepresentedObject(Some(ns_string!(""))) };
        }
    }
}
