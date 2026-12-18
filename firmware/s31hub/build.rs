use hub_core::rgmii::{self, ClockError, TxClockSource};

fn main() {
    embuild::espidf::sysenv::output();
    // zrh_espapp::cpanic records the last ESP-IDF panic before ESP-IDF
    // handles it.
    println!("cargo:rustc-link-arg=-Wl,--wrap=esp_panic_handler");
    // zrh-espapp's errname: an ESP-IDF error code without a name as hex.
    println!("cargo:rustc-link-arg=-Wl,--wrap=esp_err_to_name");
    rgmii_clock();
}

/// Fails the build when the effective sdkconfig (esp-idf-sys's, with every
/// sdkconfig.defaults applied) leaves the RGMII EMAC no TX clock: the octal
/// PSRAM holds the MPLL at 400 MHz unless it runs at 250 MHz (500 MHz
/// MPLL), and 125 MHz does not divide 400 MHz (`hub_core::rgmii`; on the
/// board: "EMAC out frequency cannot be used ... 133333333 Hz").
fn rgmii_clock() {
    let Some(cfg) = embuild::espidf::sysenv::cfg_args() else {
        panic!("no ESP-IDF configuration from esp-idf-sys: the RGMII clock check cannot run");
    };
    let on = |name: &str| cfg.args.iter().any(|a| a == name);
    // Without the internal EMAC there is no RGMII clock to make.
    if !on("esp_idf_eth_use_esp32_emac") {
        return;
    }
    let source = if on("esp_idf_eth_emac_rgmii_tx_clk_src_cpll") {
        TxClockSource::Cpll
    } else if on("esp_idf_eth_emac_rgmii_tx_clk_src_apll") {
        TxClockSource::Apll
    } else if on("esp_idf_eth_emac_rgmii_tx_clk_src_mpll") {
        TxClockSource::Mpll
    } else {
        TxClockSource::Auto
    };
    let speed = on("esp_idf_spiram").then(|| {
        [40, 100, 200, 250]
            .into_iter()
            .find(|mhz| on(&format!("esp_idf_spiram_speed_{mhz}m")))
            .unwrap_or_else(|| panic!("CONFIG_SPIRAM is set but none of CONFIG_SPIRAM_SPEED_40M/100M/200M/250M"))
    });
    match rgmii::check(source, speed) {
        Ok(_) => {}
        Err(ClockError::NotDivisible { pll_hz, out_hz }) => panic!(
            "RGMII Ethernet cannot work with this sdkconfig: the EMAC's TX clock source ({source:?}) runs at {} MHz \
             ({}), which {} MHz does not divide. Set CONFIG_SPIRAM_SPEED_250M (MPLL 500 MHz) or another TX clock \
             source (docs/esp32-s31.md, hub_core::rgmii).",
            pll_hz / 1_000_000,
            speed.map_or("no PSRAM".into(), |mhz| format!("PSRAM at {mhz} MHz holds the MPLL there")),
            f64::from(out_hz) / 1e6
        ),
        Err(ClockError::CpllGrid) => {
            panic!("RGMII Ethernet cannot work with CONFIG_ETH_EMAC_RGMII_TX_CLK_SRC_CPLL: no 125 MHz from the CPLL")
        }
    }
}
