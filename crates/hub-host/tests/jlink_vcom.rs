//! `write_chunk = auto`'s detection of a SEGGER J-Link VCOM on a fake
//! `/dev` and `/sys`, laid out as Linux's: `/dev/serial/by-id` aliases,
//! `/sys/class/tty/<tty>/device` pointing at a USB interface below the USB
//! device that has `idVendor`.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use hub_host::serial::is_jlink_vcom;

const HUB: &str = "devices/pci0000:00/0000:00:14.0/usb1";

/// A USB device `dev` (vendor `vid`) below the root hub, with the tty
/// `tty` on its interface 0.
fn usb_tty(sys: &Path, dev: &str, vid: &str, tty: &str) {
    let usb = sys.join(HUB).join(dev);
    fs::create_dir_all(usb.join(format!("{dev}:1.0/tty/{tty}"))).unwrap();
    fs::write(usb.join("idVendor"), format!("{vid}\n")).unwrap();
    let class = sys.join("class/tty").join(tty);
    fs::create_dir_all(&class).unwrap();
    symlink(
        format!("../../../{HUB}/{dev}/{dev}:1.0"),
        class.join("device"),
    )
    .unwrap();
}

fn tree() -> PathBuf {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("jlink-vcom-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (dev, sys) = (root.join("dev"), root.join("sys"));
    fs::create_dir_all(dev.join("serial/by-id")).unwrap();
    for tty in ["ttyACM0", "ttyACM1", "ttyACM2", "ttyUSB0", "ttyS0"] {
        fs::write(dev.join(tty), b"").unwrap();
    }
    for (alias, tty) in [
        ("usb-SEGGER_J-Link_000683221804-if00", "ttyACM0"),
        (
            "usb-Silicon_Labs_CP2102N_USB_to_UART_Bridge-if00-port0",
            "ttyUSB0",
        ),
    ] {
        symlink(format!("../../{tty}"), dev.join("serial/by-id").join(alias)).unwrap();
    }
    // A udev short name.
    symlink("ttyACM1", dev.join("zigbee")).unwrap();
    fs::create_dir_all(sys.join(HUB)).unwrap();
    fs::write(sys.join(HUB).join("idVendor"), "1d6b\n").unwrap();
    usb_tty(&sys, "1-1", "1366", "ttyACM0");
    // A J-Link without its by-id alias (a container without /dev/serial).
    usb_tty(&sys, "1-3", "1366", "ttyACM1");
    usb_tty(&sys, "1-2", "10c4", "ttyUSB0");
    usb_tty(&sys, "1-4", "2fe3", "ttyACM2");
    // A UART on the board: no USB device above it.
    fs::create_dir_all(sys.join("devices/platform/serial8250/tty/ttyS0")).unwrap();
    fs::create_dir_all(sys.join("class/tty/ttyS0")).unwrap();
    symlink(
        "../../../devices/platform/serial8250",
        sys.join("class/tty/ttyS0/device"),
    )
    .unwrap();
    root
}

#[test]
fn a_jlink_vcom_by_its_name_alias_or_usb_vendor() {
    let root = tree();
    let (dev, sys) = (root.join("dev"), root.join("sys"));
    let jlink = |p: &Path| is_jlink_vcom(p, &dev, &sys);
    let by_id = dev.join("serial/by-id");
    for (path, want) in [
        // The name, even where nothing is behind it.
        (
            PathBuf::from("/dev/serial/by-id/usb-SEGGER_J-Link_000683221804-if00"),
            true,
        ),
        (by_id.join("usb-SEGGER_J-Link_000683221804-if00"), true),
        // Its by-id alias (and its USB vendor).
        (dev.join("ttyACM0"), true),
        // The USB vendor 0x1366, through a symbolic link.
        (dev.join("ttyACM1"), true),
        (dev.join("zigbee"), true),
        (dev.join("ttyACM2"), false),
        (dev.join("ttyUSB0"), false),
        (
            by_id.join("usb-Silicon_Labs_CP2102N_USB_to_UART_Bridge-if00-port0"),
            false,
        ),
        (dev.join("ttyS0"), false),
        (dev.join("ttyACM9"), false),
    ] {
        assert_eq!(jlink(&path), want, "{}", path.display());
    }
    // Without /dev/serial and /sys nothing but the name tells.
    let none = root.join("none");
    assert!(!is_jlink_vcom(&dev.join("ttyACM0"), &none, &none));
    fs::remove_dir_all(&root).unwrap();
}
