//! The board's BOOT button (GPIO61, active low, the only user button), polled
//! by the network loop every 50 ms (`hub_core::setup::gesture`), as the S3
//! hub polls its BOOT button (firmware/hub/src/net.rs):
//!
//! - held 3–10 s: the link button (`hub/link/start`: the client waiting
//!   gets the API token; `zrh_espapp::setup::hold`);
//! - a short press: permit join on the other hubs; nothing here (no radio).
//!
//! GPIO61 is a strapping pin: held at reset it starts the ROM loader.

use std::time::Instant;

use esp_idf_svc::sys;
use hub_core::setup::{Gesture, gesture};
use log::info;

use crate::board::BOOT_BUTTON;

/// How the link button is pressed, as the client shows it.
pub const LINK_PRESS: &str = "hold the board's BOOT button for 3–10 s, then release it";

/// The button's state.
pub struct Button {
    down_since: Option<Instant>,
}

impl Button {
    /// The pin as an input with its pull-up (the board pulls it up too).
    pub fn new() -> Button {
        unsafe {
            sys::gpio_reset_pin(BOOT_BUTTON);
            sys::gpio_set_direction(BOOT_BUTTON, sys::gpio_mode_t_GPIO_MODE_INPUT);
            sys::gpio_set_pull_mode(BOOT_BUTTON, sys::gpio_pull_mode_t_GPIO_PULLUP_ONLY);
        }
        Button { down_since: None }
    }

    /// One look at the pin; a release acts on how long it was held.
    pub fn poll(&mut self) {
        let down = unsafe { sys::gpio_get_level(BOOT_BUTTON) } == 0;
        match (down, self.down_since) {
            (true, None) => self.down_since = Some(Instant::now()),
            (false, Some(since)) => {
                self.down_since = None;
                released(since.elapsed().as_millis() as u64);
            }
            _ => {}
        }
    }
}

/// The button was released `ms` after it went down.
fn released(ms: u64) {
    match gesture(ms) {
        Gesture::SetupConfirm => {
            // `hold` logs what it granted or voided.
            if zrh_espapp::setup::hold(ms) == zrh_espapp::setup::Hold::Nothing {
                info!("BOOT held for {ms} ms: nothing waits for a confirmation (API token)");
            }
        }
        Gesture::PermitJoin => info!("BOOT pressed for {ms} ms: no Zigbee radio, no joining to open"),
        Gesture::Ignore | Gesture::TooLong => {}
    }
}
