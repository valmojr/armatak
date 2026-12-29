//! What one broadcast puts on the wire, decoded with `wire` and checked
//! against the values the script handed in.

use arma_rs::FromArma;

use super::packets::{autopilot_version_packet, home_position_packet, time_boot_ms};
use super::payload::UasSystemPayload;
use super::send::system_packets;
use super::state::{forget_system, latest_system, record_system};
use super::wire::{decode, find, Frame};
use crate::klv::frame::{FrameMeta, Labels, MapTransform, V3};
use crate::klv::st0601;

/// AUTOPILOT_VERSION carries the same identity, now at the wire offsets:
/// uid after capabilities, uid2 after the 60 base bytes.
#[test]
fn autopilot_version_identity_at_wire_offsets() {
    let f = decode(&autopilot_version_packet(
        9,
        "00112233-4455-6677-8899-aabbccddeeff",
    ));
    assert_eq!(
        f.u64(8),
        u64::from_le_bytes([0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77])
    );
    assert_eq!(f.u32(16), 0x010100FF, "flight_sw_version");
    assert_eq!((f.u16(32), f.u16(34)), (0x5441, 0x5541), "vendor, product");
    assert_eq!(
        &f.payload[60..76],
        &[
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD,
            0xEE, 0xFF
        ]
    );
}

