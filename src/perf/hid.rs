//! Temperature sensors via IOHIDEventSystemClient (private but stable since
//! the M1; no root). Sensors are matched by PrimaryUsagePage 0xff00 /
//! PrimaryUsage 5 and read as kIOHIDEventTypeTemperature events.
#![allow(non_snake_case)]

use std::ffi::c_void;

use super::cf::{self, CFTypeRef, Owned};

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOHIDEventSystemClientCreate(alloc: CFTypeRef) -> CFTypeRef;
    fn IOHIDEventSystemClientSetMatching(client: CFTypeRef, matching: CFTypeRef) -> i32;
    fn IOHIDEventSystemClientCopyServices(client: CFTypeRef) -> CFTypeRef;
    fn IOHIDServiceClientCopyProperty(svc: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn IOHIDServiceClientCopyEvent(svc: CFTypeRef, ty: i64, a: i32, b: i64) -> CFTypeRef;
    fn IOHIDEventGetFloatValue(ev: CFTypeRef, field: i64) -> f64;
}

const EVENT_TEMPERATURE: i64 = 15;

/// Fields drop in declaration order: the services array is released before
/// the client that vended it.
pub struct Hid {
    services: Owned,
    names: Vec<String>,
    _client: Owned,
}

// SAFETY: used from one thread at a time.
unsafe impl Send for Hid {}

impl Hid {
    pub fn open() -> Option<Hid> {
        // SAFETY: private-but-stable IOKit HID calls; ownership tracked.
        unsafe {
            let client = Owned::new(IOHIDEventSystemClientCreate(std::ptr::null()))?;
            let m = cf::mutable_dict();
            let page = cf::cfnum_i32(0xff00);
            let usage = cf::cfnum_i32(5);
            let kp = cf::cfstr("PrimaryUsagePage");
            let ku = cf::cfstr("PrimaryUsage");
            cf::CFDictionarySetValue(m.get() as *mut c_void, kp.get(), page.get());
            cf::CFDictionarySetValue(m.get() as *mut c_void, ku.get(), usage.get());
            IOHIDEventSystemClientSetMatching(client.get(), m.get());
            let services = Owned::new(IOHIDEventSystemClientCopyServices(client.get()))?;
            let key = cf::cfstr("Product");
            let names = cf::array(services.get())
                .into_iter()
                .map(|s| {
                    let p = Owned::new(IOHIDServiceClientCopyProperty(s, key.get()));
                    p.and_then(|p| cf::string(p.get())).unwrap_or_default()
                })
                .collect();
            Some(Hid {
                services,
                names,
                _client: client,
            })
        }
    }

    /// (sensor name, °C) for every sensor that answered.
    pub fn read(&self) -> Vec<(String, f64)> {
        // SAFETY: services array is owned by self.
        let svcs = unsafe { cf::array(self.services.get()) };
        let mut out = Vec::with_capacity(svcs.len());
        for (i, s) in svcs.into_iter().enumerate() {
            // SAFETY: valid service client; the event is +1.
            let v = unsafe {
                Owned::new(IOHIDServiceClientCopyEvent(s, EVENT_TEMPERATURE, 0, 0))
                    .map(|e| IOHIDEventGetFloatValue(e.get(), EVENT_TEMPERATURE << 16))
            };
            if let Some(v) = v
                && v.is_finite()
                && v > 0.0
                && v < 150.0
            {
                out.push((self.names.get(i).cloned().unwrap_or_default(), v));
            }
        }
        out
    }
}
