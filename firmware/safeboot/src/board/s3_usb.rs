//! The S3's one USB PHY back to USB-Serial-JTAG at start (the console, the
//! upload over USB, hwlab and esptool). The hub's bridge gives the PHY to
//! the USB OTG controller (TinyUSB); the routing bits live in RTC_CNTL and
//! survive the software reset into the updater (`firmware/bridge`
//! `recovery.rs`, which this follows). After a power-on the PHY is already
//! on USB-Serial-JTAG and nothing changes.

const RTC_CNTL_USB_CONF_REG: u32 = 0x6000_8120;
const RTC_CNTL_SW_HW_USB_PHY_SEL: u32 = 1 << 20;
const RTC_CNTL_SW_USB_PHY_SEL: u32 = 1 << 19;
const USB_SERIAL_JTAG_CONF0_REG: u32 = 0x6003_8018;
const USJ_PHY_SEL: u32 = 1 << 0;
const USJ_PAD_PULL_OVERRIDE: u32 = 1 << 8;
const USJ_DP_PULLUP: u32 = 1 << 9;
const USJ_USB_PAD_ENABLE: u32 = 1 << 14;
const USB_WRAP_OTG_CONF_REG: u32 = 0x6003_9000;
const USB_WRAP_PAD_PULL_OVERRIDE: u32 = 1 << 12;
const USB_WRAP_DP_PULLUP: u32 = 1 << 13;
const USB_WRAP_USB_PAD_ENABLE: u32 = 1 << 18;

unsafe fn read(reg: u32) -> u32 {
    unsafe { (reg as *const u32).read_volatile() }
}

unsafe fn rmw(reg: u32, clear: u32, set: u32) {
    let p = reg as *mut u32;
    unsafe { p.write_volatile((p.read_volatile() & !clear) | set) };
}

fn delay_ms(ms: u32) {
    std::thread::sleep(std::time::Duration::from_millis(u64::from(ms)));
}

/// Hands the PHY back to USB-Serial-JTAG when the OTG controller has it;
/// `true` when it did.
pub fn take_back() -> bool {
    let otg = unsafe {
        let rtc = read(RTC_CNTL_USB_CONF_REG);
        rtc & RTC_CNTL_SW_HW_USB_PHY_SEL != 0 && rtc & RTC_CNTL_SW_USB_PHY_SEL != 0
            || read(USB_WRAP_OTG_CONF_REG) & USB_WRAP_USB_PAD_ENABLE != 0
    };
    if !otg {
        return false;
    }
    unsafe {
        // A real disconnect first (D+ pull-up off), or the host keeps the
        // OTG device's address and never enumerates the USB-Serial-JTAG.
        rmw(USB_WRAP_OTG_CONF_REG, USB_WRAP_DP_PULLUP, USB_WRAP_PAD_PULL_OVERRIDE);
        rmw(USB_SERIAL_JTAG_CONF0_REG, USJ_DP_PULLUP, USJ_PAD_PULL_OVERRIDE);
        delay_ms(500);
        rmw(USB_WRAP_OTG_CONF_REG, USB_WRAP_USB_PAD_ENABLE | USB_WRAP_PAD_PULL_OVERRIDE, 0);
        rmw(USB_SERIAL_JTAG_CONF0_REG, USJ_PHY_SEL, USJ_USB_PAD_ENABLE);
        rmw(RTC_CNTL_USB_CONF_REG, RTC_CNTL_SW_USB_PHY_SEL, RTC_CNTL_SW_HW_USB_PHY_SEL);
        delay_ms(20);
        rmw(USB_SERIAL_JTAG_CONF0_REG, USJ_PAD_PULL_OVERRIDE, USJ_DP_PULLUP);
        delay_ms(200);
    }
    true
}
