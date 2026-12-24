use super::{Drive, request::safe_name, wire::Item};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use std::fmt::Write as _;

const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

impl Drive {
    pub(super) fn href(&self, path: &[String], directory: bool) -> String {
        let mut value = self.prefix.clone();
        for name in path {
            let _ = write!(value, "/{}", utf8_percent_encode(name, PATH_SEGMENT));
        }
        if directory || path.is_empty() {
            value.push('/');
        }
        value
    }

    pub(super) fn properties(&self, mut path: Vec<String>, items: Vec<Item>) -> String {
        let mut xml = String::from(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus xmlns:D=\"DAV:\">",
        );
        for (i, item) in items.into_iter().enumerate() {
            // The first item describes the requested path; only children add a segment.
            let name = if i == 0 {
                &item.name
            } else {
                if !safe_name(&item.name) {
                    continue;
                }
                path.push(item.name);
                path.last().unwrap()
            };
            let href = self.href(&path, item.directory);
            let kind = if item.directory {
                "<D:collection/>"
            } else {
                ""
            };
            let _ = write!(
                xml,
                "<D:response><D:href>{href}</D:href><D:propstat><D:prop><D:displayname>"
            );
            escape(&mut xml, name);
            let _ = write!(
                xml,
                "</D:displayname><D:resourcetype>{kind}</D:resourcetype><D:getcontentlength>{}</D:getcontentlength>",
                item.size
            );
            if let Some(date) = http_date(item.modified) {
                let _ = write!(xml, "<D:getlastmodified>{date}</D:getlastmodified>");
            }
            if self.writable {
                self.lock_properties(&mut xml, &path);
            }
            xml.push_str("</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>");
            if i != 0 {
                path.pop();
            }
        }
        xml.push_str("</D:multistatus>");
        xml
    }

    fn lock_properties(&self, xml: &mut String, path: &[String]) {
        xml.push_str("<D:supportedlock><D:lockentry><D:lockscope><D:exclusive/></D:lockscope>\
                      <D:locktype><D:write/></D:locktype></D:lockentry></D:supportedlock><D:lockdiscovery>");
        for lock in self.locks.iter().filter(|lock| lock.applies(path)) {
            xml.push_str(&lock.xml(&self.href(&lock.path, false)));
        }
        xml.push_str("</D:lockdiscovery>");
    }
}

fn escape(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\u{fffe}' | '\u{ffff}' => (),
            ch if ch.is_control() => (),
            _ => out.push(ch),
        }
    }
}

fn http_date(millis: u64) -> Option<String> {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    if millis == 0 {
        return None;
    }
    let seconds = libc::time_t::try_from(millis / 1000).ok()?;
    let mut tm = std::mem::MaybeUninit::uninit();
    // gmtime_r writes the caller-owned tm, or returns null when the timestamp is out of range.
    let tm = unsafe { libc::gmtime_r(&seconds, tm.as_mut_ptr()).as_ref()? };
    let year = tm.tm_year.checked_add(1900)?;
    if !(0..=9999).contains(&year) {
        return None;
    }
    Some(format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
        DAYS[tm.tm_wday as usize],
        tm.tm_mday,
        MONTHS[tm.tm_mon as usize],
        year,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    ))
}
