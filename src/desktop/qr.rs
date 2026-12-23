use block2::RcBlock;
use objc2::{MainThreadMarker, rc::Retained, runtime::Bool};
use objc2_app_kit::{NSBezierPath, NSColor, NSImage, NSImageView, NSMenu, NSMenuItem};
use objc2_foundation::{NSPoint, NSRect, NSSize, ns_string};

pub(super) fn qr_item(mtm: MainThreadMarker, phone_url: &str) -> Retained<NSMenuItem> {
    let qr = crate::qr::encode(phone_url);
    let side = f64::from(qr.size() + 8) * 6.0;
    let size = NSSize::new(side, side);
    let draw = RcBlock::new(move |bounds: NSRect| {
        NSColor::whiteColor().setFill();
        NSBezierPath::fillRect(bounds);
        NSColor::blackColor().setFill();
        for y in 0..qr.size() {
            for x in 0..qr.size() {
                if qr.get_module(x, y) {
                    let point = NSPoint::new(f64::from(x + 4) * 6.0, f64::from(y + 4) * 6.0);
                    NSBezierPath::fillRect(NSRect::new(point, NSSize::new(6.0, 6.0)));
                }
            }
        }
        Bool::YES
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(size, true, &draw);
    let title = ns_string!("QR-код для телефона");
    image.setAccessibilityDescription(Some(title));
    let view = NSImageView::imageViewWithImage(&image, mtm);
    view.setFrameSize(size);
    let code = NSMenuItem::new(mtm);
    code.setView(Some(&view));
    let submenu = NSMenu::new(mtm);
    submenu.setAutoenablesItems(false);
    submenu.addItem(&code);
    let item = NSMenuItem::new(mtm);
    item.setTitle(title);
    item.setSubmenu(Some(&submenu));
    item
}
