use qrcodegen::{QrCode, QrCodeEcc};
use std::fmt::Write as _;

pub fn encode(url: &str) -> QrCode {
    QrCode::encode_text(url, QrCodeEcc::Medium).expect("IPv4 URL fits in a QR code")
}

pub fn svg(url: &str) -> String {
    let code = encode(url);
    let side = code.size() + 8;
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-4 -4 {side} {side}" shape-rendering="crispEdges"><rect x="-4" y="-4" width="100%" height="100%" fill="white"/><path d=""#
    );
    for y in 0..code.size() {
        for x in 0..code.size() {
            if code.get_module(x, y) {
                write!(svg, "M{x} {y}h1v1h-1z").unwrap();
            }
        }
    }
    svg.push_str(r#""/></svg>"#);
    svg
}
