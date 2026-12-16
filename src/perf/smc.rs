//! AppleSMC user client: read-only key access, no root needed.
//! Used for system power (PSTR), fans (F0Ac…) and temperature keys.

use std::ffi::c_void;

use super::cf::{self, IoObject};

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Vers {
    major: u8,
    minor: u8,
    build: u8,
    reserved: u8,
    release: u16,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct PLimit {
    version: u16,
    length: u16,
    cpu: u32,
    gpu: u32,
    mem: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct KeyInfo {
    size: u32,
    ty: u32,
    attr: u8,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct KeyData {
    key: u32,
    vers: Vers,
    plimit: PLimit,
    info: KeyInfo,
    result: u8,
    status: u8,
    data8: u8,
    data32: u32,
    bytes: [u8; 32],
}

const SEL: u32 = 2;
const CMD_READ_BYTES: u8 = 5;
const CMD_KEY_BY_INDEX: u8 = 8;
const CMD_KEY_INFO: u8 = 9;

pub fn fourcc(s: &str) -> u32 {
    s.bytes().take(4).fold(0, |a, b| (a << 8) | b as u32)
}

pub fn fourcc_str(v: u32) -> String {
    v.to_be_bytes().iter().map(|&b| b as char).collect()
}

/// Decode an SMC value of type `ty` (fourcc) to f64.
pub fn decode(ty: &str, b: &[u8]) -> Option<f64> {
    match ty {
        "flt " if b.len() >= 4 => Some(f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64),
        "ui8 " if !b.is_empty() => Some(b[0] as f64),
        "ui16" if b.len() >= 2 => Some(u16::from_be_bytes([b[0], b[1]]) as f64),
        "ui32" if b.len() >= 4 => Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as f64),
        "sp78" if b.len() >= 2 => Some(i16::from_be_bytes([b[0], b[1]]) as f64 / 256.0),
        "fpe2" if b.len() >= 2 => Some(u16::from_be_bytes([b[0], b[1]]) as f64 / 4.0),
        "ioft" if b.len() >= 8 => Some(
            u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f64 / 65536.0,
        ),
        _ => None,
    }
}

pub struct Smc {
    conn: IoObject,
    info: std::collections::HashMap<u32, KeyInfo>,
}

unsafe extern "C" {
    static mach_task_self_: u32;
}

impl Smc {
    pub fn open() -> Option<Smc> {
        let svcs = cf::services("AppleSMC");
        let mut conn = 0;
        // Prefer the keys endpoint (Apple Silicon); else the first service.
        let pick = svcs
            .iter()
            .copied()
            .find(|&s| cf::entry_name(s) == "AppleSMCKeysEndpoint")
            .or_else(|| svcs.first().copied());
        let ok = pick.is_some_and(|s| {
            // SAFETY: valid service; mach_task_self_ is the task port.
            unsafe { cf::IOServiceOpen(s, mach_task_self_, 0, &mut conn) == 0 }
        });
        cf::release_all(&svcs);
        ok.then(|| Smc {
            conn,
            info: Default::default(),
        })
    }

    fn call(&self, input: &KeyData) -> Option<KeyData> {
        let mut out = KeyData::default();
        let mut size = std::mem::size_of::<KeyData>();
        // SAFETY: in/out structs are the size the driver expects.
        let kr = unsafe {
            cf::IOConnectCallStructMethod(
                self.conn,
                SEL,
                input as *const KeyData as *const c_void,
                std::mem::size_of::<KeyData>(),
                &mut out as *mut KeyData as *mut c_void,
                &mut size,
            )
        };
        (kr == 0 && out.result == 0).then_some(out)
    }

    fn key_info(&mut self, key: u32) -> Option<KeyInfo> {
        if let Some(i) = self.info.get(&key) {
            return Some(*i);
        }
        let inp = KeyData {
            key,
            data8: CMD_KEY_INFO,
            ..Default::default()
        };
        let i = self.call(&inp)?.info;
        self.info.insert(key, i);
        Some(i)
    }

    /// Raw bytes and type of `key`.
    pub fn read_raw(&mut self, key: &str) -> Option<(String, Vec<u8>)> {
        let k = fourcc(key);
        let info = self.key_info(k)?;
        let inp = KeyData {
            key: k,
            info,
            data8: CMD_READ_BYTES,
            ..Default::default()
        };
        let out = self.call(&inp)?;
        let n = (info.size as usize).min(32);
        Some((fourcc_str(info.ty), out.bytes[..n].to_vec()))
    }

    pub fn read(&mut self, key: &str) -> Option<f64> {
        let (ty, b) = self.read_raw(key)?;
        decode(&ty, &b)
    }

    /// Number of keys (`#KEY`).
    pub fn key_count(&mut self) -> usize {
        self.read_raw("#KEY")
            .and_then(|(_, b)| (b.len() >= 4).then(|| u32::from_be_bytes([b[0], b[1], b[2], b[3]])))
            .unwrap_or(0) as usize
    }

    pub fn key_at(&self, i: usize) -> Option<String> {
        let inp = KeyData {
            data8: CMD_KEY_BY_INDEX,
            data32: i as u32,
            ..Default::default()
        };
        Some(fourcc_str(self.call(&inp)?.key))
    }
}

impl Drop for Smc {
    fn drop(&mut self) {
        // SAFETY: connection opened in `open`.
        unsafe { cf::IOServiceClose(self.conn) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keydata_layout() {
        assert_eq!(std::mem::size_of::<KeyData>(), 80);
    }

    #[test]
    fn decodes() {
        assert_eq!(fourcc("PSTR"), 0x5053_5452);
        assert_eq!(fourcc_str(0x5053_5452), "PSTR");
        assert_eq!(decode("flt ", &12.5f32.to_le_bytes()), Some(12.5));
        assert_eq!(decode("sp78", &[0x2d, 0x80]), Some(45.5));
        assert_eq!(decode("ui16", &[0x01, 0x00]), Some(256.0));
        assert_eq!(decode("fpe2", &[0x1f, 0x40]), Some(2000.0));
        assert_eq!(decode("zzzz", &[0]), None);
    }
}
