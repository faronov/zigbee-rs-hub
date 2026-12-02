//! Z-Stack MT frames from the NCP (`hub-znp`): the UART deframer (SOF,
//! length, FCS), then every frame as the SRSP, AREQ and request of its
//! subsystem and command ID; the NV items the backend reads from the NCP
//! (NIB, keys, TCLK table, address manager, associated devices). A frame
//! that comes out of the deframer encodes back to the same bytes.
#![no_main]

use hub_znp::frame::{Deframer, Frame};
use hub_znp::types::{
    AddrMgrEntry, ApsKeyData, AssocDevice, Nib, NwkKeyDesc, NwkSecMaterial, TclkDevEntry,
    decode_link_key_table,
};
use hub_znp::{Callback, Request, Response};
use libfuzzer_sys::fuzz_target;

fn reframe(f: &Frame) {
    let wire = f.encode().expect("a received frame fits");
    let mut d = Deframer::new();
    let mut out = Vec::new();
    d.push(&wire, &mut out);
    assert_eq!(out.as_slice(), std::slice::from_ref(f));
}

fuzz_target!(|data: &[u8]| {
    let Some((&mode, bytes)) = data.split_first() else {
        return;
    };
    if mode & 1 == 0 {
        let mut d = Deframer::new();
        let mut frames = Vec::new();
        // Two writes, split where the input says: the deframer keeps state.
        let cut = usize::from(mode >> 1).min(bytes.len());
        d.push(&bytes[..cut], &mut frames);
        d.push(&bytes[cut..], &mut frames);
        let _ = d.stats();
        for f in &frames {
            reframe(f);
            let _ = Response::decode(f).map(|r| r.status());
            let _ = Callback::decode(f);
            let _ = Request::decode(f);
        }
    } else {
        let _ = Nib::decode(bytes);
        let _ = NwkKeyDesc::decode(bytes).map(|v| v.encode());
        let _ = NwkSecMaterial::decode(bytes).map(|v| v.encode());
        let _ = TclkDevEntry::decode(bytes).map(|v| v.encode());
        let _ = ApsKeyData::decode(bytes).map(|v| v.encode());
        let _ = AddrMgrEntry::decode(bytes).map(|v| v.encode());
        let _ = AssocDevice::decode(bytes).map(|v| v.encode());
        let _ = decode_link_key_table(bytes);
    }
});
