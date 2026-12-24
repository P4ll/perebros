use crate::infrastructure::system::wifi_index;
use dispatch2::{DispatchQueue, DispatchRetained};
use std::ffi::{c_char, c_void};
use std::io::{self, Write};
use std::net::SocketAddrV4;
use std::ptr::{NonNull, null, null_mut};

pub struct Advertisement {
    service: Option<ServiceRef>,
    queue: DispatchRetained<DispatchQueue>,
}

struct ServiceRef(NonNull<c_void>);

// After scheduling, the sole owner transfers the reference to its serial queue for teardown.
unsafe impl Send for ServiceRef {}

impl ServiceRef {
    fn deallocate(self) {
        unsafe { DNSServiceRefDeallocate(self.0.as_ptr()) };
    }
}

impl Advertisement {
    pub(super) fn register(addr: SocketAddrV4, pin: &str) -> io::Result<Self> {
        if addr.port() == 0 || addr.ip().is_unspecified() || addr.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Bonjour requires a Wi-Fi listener",
            ));
        }
        let index = wifi_index(*addr.ip())?;
        // DNS-SD TXT stores each key/value as a length-prefixed byte string.
        let mut txt = [0; 1 + 4 + 64];
        txt[0] = (txt.len() - 1) as u8;
        txt[1..5].copy_from_slice(b"pin=");
        txt[5..].copy_from_slice(pin.as_bytes());
        let mut reference = null_mut();
        let code = unsafe {
            DNSServiceRegister(
                &mut reference,
                0,
                index,
                c"Perebros".as_ptr(),
                c"_perebros._tcp".as_ptr(),
                c"local.".as_ptr(),
                null(),
                addr.port().to_be(),
                txt.len() as u16,
                txt.as_ptr().cast(),
                registration_result,
                null_mut(),
            )
        };
        if code != 0 {
            return Err(registration_error(code));
        }
        let service = ServiceRef(NonNull::new(reference).expect("successful DNSServiceRegister"));
        let queue = DispatchQueue::new("Perebros.Bonjour", None);
        let code = unsafe { DNSServiceSetDispatchQueue(service.0.as_ptr(), &queue) };
        if code != 0 {
            service.deallocate();
            return Err(registration_error(code));
        }
        Ok(Self {
            service: Some(service),
            queue,
        })
    }
}

impl Drop for Advertisement {
    fn drop(&mut self) {
        if let Some(service) = self.service.take() {
            self.queue.exec_sync(move || service.deallocate());
        }
    }
}

fn registration_error(code: i32) -> io::Error {
    io::Error::other(format!("Bonjour service registration failed ({code})"))
}

type RegistrationCallback =
    extern "C" fn(*mut c_void, u32, i32, *const c_char, *const c_char, *const c_char, *mut c_void);

extern "C" fn registration_result(
    _: *mut c_void,
    _: u32,
    code: i32,
    _: *const c_char,
    _: *const c_char,
    _: *const c_char,
    _: *mut c_void,
) {
    if code != 0 {
        let _ = writeln!(
            io::stderr().lock(),
            "Perebros: {}",
            registration_error(code)
        );
    }
}

// macOS exports DNS-SD through libSystem.
unsafe extern "C" {
    fn DNSServiceRegister(
        reference: *mut *mut c_void,
        flags: u32,
        interface: u32,
        name: *const c_char,
        service: *const c_char,
        domain: *const c_char,
        host: *const c_char,
        port: u16,
        txt_len: u16,
        txt: *const c_void,
        callback: RegistrationCallback,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceSetDispatchQueue(reference: *mut c_void, queue: &DispatchQueue) -> i32;
    fn DNSServiceRefDeallocate(reference: *mut c_void);
}
