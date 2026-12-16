//! Minimal CoreFoundation / IOKit bindings for the perf sampler.
//!
//! Raw `extern "C"` so the sampler does not depend on how objc2's CF wrappers
//! model ownership; every `Owned` releases its object on drop.
#![allow(non_upper_case_globals, non_snake_case)]

use std::ffi::{CStr, CString, c_char, c_void};

pub type CFTypeRef = *const c_void;
pub type CFStringRef = *const c_void;
pub type CFDictionaryRef = *const c_void;
pub type CFMutableDictionaryRef = *mut c_void;
pub type CFArrayRef = *const c_void;
pub type CFNumberRef = *const c_void;
pub type CFDataRef = *const c_void;
pub type CFAllocatorRef = *const c_void;
pub type CFIndex = isize;
pub type CFTypeID = usize;
pub type IoObject = u32;
pub type KernReturn = i32;

pub const kCFStringEncodingUTF8: u32 = 0x0800_0100;
pub const kCFNumberSInt32Type: i32 = 3;
pub const kCFNumberSInt64Type: i32 = 4;
pub const kCFNumberDoubleType: i32 = 13;

#[repr(C)]
pub struct CFDictionaryKeyCallBacks {
    _p: [u8; 0],
}
#[repr(C)]
pub struct CFDictionaryValueCallBacks {
    _p: [u8; 0],
}
#[repr(C)]
pub struct CFArrayCallBacks {
    _p: [u8; 0],
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub static kCFTypeDictionaryKeyCallBacks: CFDictionaryKeyCallBacks;
    pub static kCFTypeDictionaryValueCallBacks: CFDictionaryValueCallBacks;
    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    pub fn CFStringGetTypeID() -> CFTypeID;
    pub fn CFNumberGetTypeID() -> CFTypeID;
    pub fn CFDataGetTypeID() -> CFTypeID;
    pub fn CFArrayGetTypeID() -> CFTypeID;
    pub fn CFDictionaryGetTypeID() -> CFTypeID;
    pub fn CFStringCreateWithCString(
        alloc: CFAllocatorRef,
        s: *const c_char,
        enc: u32,
    ) -> CFStringRef;
    pub fn CFStringGetCString(s: CFStringRef, buf: *mut c_char, len: CFIndex, enc: u32) -> bool;
    pub fn CFDictionaryGetValue(d: CFDictionaryRef, key: CFTypeRef) -> CFTypeRef;
    pub fn CFDictionaryCreateMutable(
        alloc: CFAllocatorRef,
        cap: CFIndex,
        kcb: *const CFDictionaryKeyCallBacks,
        vcb: *const CFDictionaryValueCallBacks,
    ) -> CFMutableDictionaryRef;
    pub fn CFDictionaryGetCount(d: CFDictionaryRef) -> CFIndex;
    pub fn CFDictionaryGetKeysAndValues(
        d: CFDictionaryRef,
        keys: *mut CFTypeRef,
        values: *mut CFTypeRef,
    );
    pub fn CFDictionarySetValue(d: CFMutableDictionaryRef, k: CFTypeRef, v: CFTypeRef);
    pub static kCFTypeArrayCallBacks: CFArrayCallBacks;
    pub fn CFArrayCreate(
        alloc: CFAllocatorRef,
        values: *const CFTypeRef,
        n: CFIndex,
        cb: *const CFArrayCallBacks,
    ) -> CFArrayRef;
    pub fn CFDictionaryCreateMutableCopy(
        alloc: CFAllocatorRef,
        cap: CFIndex,
        d: CFDictionaryRef,
    ) -> CFMutableDictionaryRef;
    pub fn CFArrayGetCount(a: CFArrayRef) -> CFIndex;
    pub fn CFArrayGetValueAtIndex(a: CFArrayRef, i: CFIndex) -> CFTypeRef;
    pub fn CFNumberCreate(alloc: CFAllocatorRef, ty: i32, v: *const c_void) -> CFNumberRef;
    pub fn CFNumberGetValue(n: CFNumberRef, ty: i32, out: *mut c_void) -> bool;
    pub fn CFDataGetLength(d: CFDataRef) -> CFIndex;
    pub fn CFDataGetBytePtr(d: CFDataRef) -> *const u8;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    pub fn IOServiceMatching(name: *const c_char) -> CFMutableDictionaryRef;
    pub fn IOServiceGetMatchingServices(
        main: u32,
        matching: CFDictionaryRef,
        it: *mut IoObject,
    ) -> KernReturn;
    pub fn IOIteratorNext(it: IoObject) -> IoObject;
    pub fn IOObjectRelease(o: IoObject) -> KernReturn;
    pub fn IORegistryEntryCreateCFProperty(
        e: IoObject,
        key: CFStringRef,
        alloc: CFAllocatorRef,
        opts: u32,
    ) -> CFTypeRef;
    pub fn IORegistryEntryGetName(e: IoObject, name: *mut c_char) -> KernReturn;
    pub fn IOServiceOpen(service: IoObject, task: u32, ty: u32, conn: *mut IoObject) -> KernReturn;
    pub fn IOServiceClose(conn: IoObject) -> KernReturn;
    pub fn IOConnectCallStructMethod(
        conn: IoObject,
        selector: u32,
        input: *const c_void,
        in_size: usize,
        output: *mut c_void,
        out_size: *mut usize,
    ) -> KernReturn;
}

/// An owned CF object (released on drop).
pub struct Owned(CFTypeRef);

impl Owned {
    /// Takes ownership of a +1 reference; `None` for null.
    pub fn new(p: CFTypeRef) -> Option<Owned> {
        (!p.is_null()).then_some(Owned(p))
    }
    pub fn get(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: we hold one reference to a non-null CF object.
            unsafe { CFRelease(self.0) }
        }
    }
}

// SAFETY: CF objects are thread-safe to retain/release; the sampler uses each
// object from one thread at a time.
unsafe impl Send for Owned {}

pub fn cfstr(s: &str) -> Owned {
    let c = CString::new(s).unwrap_or_default();
    // SAFETY: valid NUL-terminated UTF-8.
    Owned(unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), kCFStringEncodingUTF8) })
}

/// # Safety
/// `p` must be null or a valid CF object.
pub unsafe fn is_type(p: CFTypeRef, id: CFTypeID) -> bool {
    !p.is_null() && unsafe { CFGetTypeID(p) } == id
}

/// # Safety
/// `s` must be null or a valid CF object.
pub unsafe fn string(s: CFTypeRef) -> Option<String> {
    if !unsafe { is_type(s, CFStringGetTypeID()) } {
        return None;
    }
    let mut buf = [0 as c_char; 512];
    // SAFETY: buffer length passed matches; NUL-terminated on success.
    unsafe {
        if CFStringGetCString(
            s,
            buf.as_mut_ptr(),
            buf.len() as CFIndex,
            kCFStringEncodingUTF8,
        ) {
            Some(CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned())
        } else {
            None
        }
    }
}

/// # Safety
/// `d` must be a valid CFDictionary.
pub unsafe fn dict_get(d: CFTypeRef, key: &str) -> CFTypeRef {
    let k = cfstr(key);
    unsafe { CFDictionaryGetValue(d, k.get()) }
}

/// # Safety
/// `n` must be null or a valid CF object.
pub unsafe fn number_i64(n: CFTypeRef) -> Option<i64> {
    if !unsafe { is_type(n, CFNumberGetTypeID()) } {
        return None;
    }
    let mut v: i64 = 0;
    unsafe { CFNumberGetValue(n, kCFNumberSInt64Type, &mut v as *mut i64 as *mut c_void) }
        .then_some(v)
}

/// # Safety
/// `d` must be null or a valid CF object.
pub unsafe fn data(d: CFTypeRef) -> Option<Vec<u8>> {
    if !unsafe { is_type(d, CFDataGetTypeID()) } {
        return None;
    }
    let n = unsafe { CFDataGetLength(d) }.max(0) as usize;
    let p = unsafe { CFDataGetBytePtr(d) };
    if p.is_null() || n == 0 {
        return Some(Vec::new());
    }
    Some(unsafe { std::slice::from_raw_parts(p, n) }.to_vec())
}

/// # Safety
/// `a` must be null or a valid CF object.
pub unsafe fn array(a: CFTypeRef) -> Vec<CFTypeRef> {
    if !unsafe { is_type(a, CFArrayGetTypeID()) } {
        return Vec::new();
    }
    let n = unsafe { CFArrayGetCount(a) };
    (0..n)
        .map(|i| unsafe { CFArrayGetValueAtIndex(a, i) })
        .collect()
}

/// Keys and values of a CFDictionary (borrowed).
///
/// # Safety
/// `d` must be null or a valid CF object.
pub unsafe fn dict_entries(d: CFTypeRef) -> Vec<(CFTypeRef, CFTypeRef)> {
    if d.is_null() || unsafe { CFGetTypeID(d) } != unsafe { CFDictionaryGetTypeID() } {
        return Vec::new();
    }
    let n = unsafe { CFDictionaryGetCount(d) }.max(0) as usize;
    let mut k = vec![std::ptr::null(); n];
    let mut v = vec![std::ptr::null(); n];
    unsafe { CFDictionaryGetKeysAndValues(d, k.as_mut_ptr(), v.as_mut_ptr()) };
    k.into_iter().zip(v).collect()
}

pub fn cfnum_i32(v: i32) -> Owned {
    // SAFETY: pointer to a live i32.
    Owned(unsafe {
        CFNumberCreate(
            std::ptr::null(),
            kCFNumberSInt32Type,
            &v as *const i32 as *const c_void,
        )
    })
}

/// A new empty mutable CF dictionary with CFType callbacks.
pub fn mutable_dict() -> Owned {
    // SAFETY: standard callbacks.
    Owned(unsafe {
        CFDictionaryCreateMutable(
            std::ptr::null(),
            0,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        )
    })
}

/// A new CFArray of `items` (each retained by the array).
pub fn array_of(items: &[CFTypeRef]) -> Owned {
    // SAFETY: valid CF objects; standard callbacks.
    Owned(unsafe {
        CFArrayCreate(
            std::ptr::null(),
            items.as_ptr(),
            items.len() as CFIndex,
            &kCFTypeArrayCallBacks,
        )
    })
}

/// IOKit services matching a class name (+1 each; release with `release_all`).
pub fn services(class: &str) -> Vec<IoObject> {
    let c = CString::new(class).unwrap_or_default();
    let mut out = Vec::new();
    // SAFETY: plain IOKit calls; the matching dict is consumed by the call.
    unsafe {
        let m = IOServiceMatching(c.as_ptr());
        if m.is_null() {
            return out;
        }
        let mut it: IoObject = 0;
        if IOServiceGetMatchingServices(0, m, &mut it) != 0 {
            return out;
        }
        loop {
            let s = IOIteratorNext(it);
            if s == 0 {
                break;
            }
            out.push(s);
        }
        IOObjectRelease(it);
    }
    out
}

/// Registry entry name of `e`.
pub fn entry_name(e: IoObject) -> String {
    let mut buf = [0 as c_char; 128];
    // SAFETY: io_name_t is 128 bytes.
    unsafe {
        if IORegistryEntryGetName(e, buf.as_mut_ptr()) != 0 {
            return String::new();
        }
        CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
    }
}

/// One property of a registry entry (+1 reference).
pub fn property(e: IoObject, key: &str) -> Option<Owned> {
    let k = cfstr(key);
    // SAFETY: valid entry and key.
    Owned::new(unsafe { IORegistryEntryCreateCFProperty(e, k.get(), std::ptr::null(), 0) })
}

/// Release every object in `v`.
pub fn release_all(v: &[IoObject]) {
    for &o in v {
        // SAFETY: each was returned +1 by IOKit.
        unsafe { IOObjectRelease(o) };
    }
}
