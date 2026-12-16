//! IOReport (private libIOReport.dylib): energy, DVFS residency and
//! bandwidth counters readable without root. Same calls as macmon.
#![allow(non_snake_case)]

use std::ffi::c_void;
use std::time::Instant;

use super::cf::{self, CFTypeRef, Owned};

#[link(name = "IOReport", kind = "dylib")]
unsafe extern "C" {
    fn IOReportCopyAllChannels(a: u64, b: u64) -> CFTypeRef;
    fn IOReportCopyChannelsInGroup(
        group: CFTypeRef,
        subgroup: CFTypeRef,
        a: u64,
        b: u64,
        c: u64,
    ) -> CFTypeRef;
    fn IOReportMergeChannels(a: CFTypeRef, b: CFTypeRef, nil: CFTypeRef);
    fn IOReportCreateSubscription(
        a: *const c_void,
        chans: CFTypeRef,
        out: *mut CFTypeRef,
        d: u64,
        e: CFTypeRef,
    ) -> CFTypeRef;
    fn IOReportCreateSamples(sub: CFTypeRef, chans: CFTypeRef, a: CFTypeRef) -> CFTypeRef;
    fn IOReportCreateSamplesDelta(a: CFTypeRef, b: CFTypeRef, c: CFTypeRef) -> CFTypeRef;
    fn IOReportChannelGetGroup(ch: CFTypeRef) -> CFTypeRef;
    fn IOReportChannelGetSubGroup(ch: CFTypeRef) -> CFTypeRef;
    fn IOReportChannelGetChannelName(ch: CFTypeRef) -> CFTypeRef;
    fn IOReportChannelGetUnitLabel(ch: CFTypeRef) -> CFTypeRef;
    fn IOReportChannelGetFormat(ch: CFTypeRef) -> u8;
    fn IOReportSimpleGetIntegerValue(ch: CFTypeRef, a: i32) -> i64;
    fn IOReportStateGetCount(ch: CFTypeRef) -> i32;
    fn IOReportStateGetNameForIndex(ch: CFTypeRef, i: i32) -> CFTypeRef;
    fn IOReportStateGetResidency(ch: CFTypeRef, i: i32) -> i64;
}

const FORMAT_SIMPLE: u8 = 1;
const FORMAT_STATE: u8 = 2;

/// One channel of a delta sample, copied out of CF.
#[derive(Debug, Clone, PartialEq)]
pub struct Channel {
    pub group: String,
    pub subgroup: String,
    pub name: String,
    pub unit: String,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Simple(i64),
    /// (state name, residency ticks)
    States(Vec<(String, i64)>),
    Other(u8),
}

/// # Safety
/// `ch` must be an IOReport channel dictionary.
unsafe fn read_channel(ch: CFTypeRef) -> Channel {
    unsafe {
        let s = |p: CFTypeRef| cf::string(p).unwrap_or_default();
        let fmt = IOReportChannelGetFormat(ch);
        let value = match fmt {
            FORMAT_SIMPLE => Value::Simple(IOReportSimpleGetIntegerValue(ch, 0)),
            FORMAT_STATE => {
                let n = IOReportStateGetCount(ch).max(0);
                Value::States(
                    (0..n)
                        .map(|i| {
                            (
                                s(IOReportStateGetNameForIndex(ch, i)),
                                IOReportStateGetResidency(ch, i),
                            )
                        })
                        .collect(),
                )
            }
            f => Value::Other(f),
        };
        Channel {
            group: s(IOReportChannelGetGroup(ch)),
            subgroup: s(IOReportChannelGetSubGroup(ch)),
            name: s(IOReportChannelGetChannelName(ch)),
            unit: s(IOReportChannelGetUnitLabel(ch)),
            value,
        }
    }
}

/// # Safety
/// `samples` must be an IOReport samples dictionary.
unsafe fn channels_of(samples: CFTypeRef) -> Vec<Channel> {
    unsafe {
        let arr = cf::dict_get(samples, "IOReportChannels");
        cf::array(arr)
            .into_iter()
            .map(|c| read_channel(c))
            .collect()
    }
}

/// Every channel the system publishes (group/subgroup/name/unit, no values
/// sampled). Used by the probe.
pub fn all_channels() -> Vec<Channel> {
    // SAFETY: IOReport returns a +1 dictionary or null.
    unsafe {
        let Some(d) = Owned::new(IOReportCopyAllChannels(0, 0)) else {
            return Vec::new();
        };
        channels_of(d.get())
    }
}

/// A subscription to some IOReport groups; `sample` returns the delta since
/// the previous call.
pub struct Subscription {
    sub: Owned,
    chans: Owned,
    prev: Option<(Owned, Instant)>,
}

impl Subscription {
    /// `groups`: (group, optional subgroup). `None` if nothing matched.
    pub fn new(groups: &[(&str, Option<&str>)]) -> Option<Subscription> {
        // SAFETY: IOReport/CF calls with valid arguments; ownership tracked by Owned.
        unsafe {
            let mut merged: Option<Owned> = None;
            for (g, sg) in groups {
                let g = cf::cfstr(g);
                let sg = sg.map(cf::cfstr);
                let d = IOReportCopyChannelsInGroup(
                    g.get(),
                    sg.as_ref().map_or(std::ptr::null(), |s| s.get()),
                    0,
                    0,
                    0,
                );
                let Some(d) = Owned::new(d) else { continue };
                if cf::array(cf::dict_get(d.get(), "IOReportChannels")).is_empty() {
                    continue;
                }
                match &merged {
                    None => merged = Some(d),
                    Some(m) => IOReportMergeChannels(m.get(), d.get(), std::ptr::null()),
                }
            }
            let chans = merged?;
            let mut subscribed: CFTypeRef = std::ptr::null();
            let sub = Owned::new(IOReportCreateSubscription(
                std::ptr::null(),
                chans.get(),
                &mut subscribed,
                0,
                std::ptr::null(),
            ))?;
            // `subscribed` is +1 and unused: release it.
            drop(Owned::new(subscribed));
            Some(Subscription {
                sub,
                chans,
                prev: None,
            })
        }
    }

    /// Delta channels since the last call and its length in seconds; the
    /// first call only primes and returns `None`.
    pub fn sample(&mut self) -> Option<(Vec<Channel>, f64)> {
        // SAFETY: valid subscription; samples are +1 and owned.
        unsafe {
            let now = Instant::now();
            let cur = Owned::new(IOReportCreateSamples(
                self.sub.get(),
                self.chans.get(),
                std::ptr::null(),
            ))?;
            let prev = self.prev.replace((cur, now));
            let (prev, t0) = prev?;
            let cur = &self.prev.as_ref()?.0;
            let delta = Owned::new(IOReportCreateSamplesDelta(
                prev.get(),
                cur.get(),
                std::ptr::null(),
            ))?;
            let dt = now.duration_since(t0).as_secs_f64();
            Some((channels_of(delta.get()), dt))
        }
    }
}
