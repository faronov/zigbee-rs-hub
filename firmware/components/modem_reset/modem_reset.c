/*
 * The ESP32-S31's modem (Wi-Fi, Bluetooth and 802.15.4) is reset at every
 * start (docs/esp32-s31.md, "The modem after a restart").
 *
 * A restart by software or after a panic leaves in the modem what the running
 * receiver had there, and the PHY calibration of the next start can go wrong:
 * an ESP32-H2 heard hardly any weak Zigbee device after such a restart
 * (faronov/zigbee-rs#227). ESP-IDF resets the modem when it restarts, but on
 * the ESP32-S31 only since
 *
 *   https://github.com/espressif/esp-idf/commit/32723f0e2
 *   "fix(esp_system): reset modem domain on exit via modem LL" (2026-12-17)
 *
 * which no v6.1 or v6.2 release has. This does the same resets in the same
 * order. At the start and not before the restart, so that the first start
 * after an update from an older image is covered too.
 *
 * REMOVE this component once this image's ESP-IDF has that commit, and every
 * image an update can start from had it (or this component).
 *
 * Where: esp_perip_clk_init is the first code that sets up the modem's clocks
 * (cpu_start.c, long before app_main, Wi-Fi and the Zigbee radio). Later would
 * undo the slow clock chosen there.
 */

#include <stdbool.h>

#include "hal/modem_clock_ll.h"
#include "hal/modem_lpcon_ll.h"
#include "hal/modem_syscon_ll.h"
#include "hal/regi2c_ctrl_ll.h"
#include "sdkconfig.h"
#include "soc/hp_sys_clkrst_struct.h"
#include "modem/modem_lpcon_struct.h"
#include "modem/modem_syscon_struct.h"

#if !CONFIG_IDF_TARGET_ESP32S31
#error "modem_reset: written for the ESP32-S31, the other chips' ESP-IDF does this itself"
#endif

void __real_esp_perip_clk_init(void);

static void reset_modem(void)
{
    /* The bus to the analogue registers (PLLs, regulators) has its clock in
     * the modem's registers. The bootloader chose it, ESP-IDF counts its
     * users: as before afterwards. */
    const bool analog_bus_clock = MODEM_LPCON.clk_conf.clk_i2c_mst_en;
    const bool analog_bus_clock_forced = MODEM_LPCON.clk_conf_force_on.clk_i2c_mst_fo;

    HP_SYS_CLKRST.modem_ctrl0.reg_modem_clk_en = 1;
    _modem_clock_ll_ungate();
    modem_syscon_ll_reset_all(&MODEM_SYSCON);
    modem_lpcon_ll_reset_all(&MODEM_LPCON);
    HP_SYS_CLKRST.modem_conf.modem_rst_en = 1;
    HP_SYS_CLKRST.modem_conf.modem_rst_en = 0;

    MODEM_LPCON.clk_conf_force_on.clk_i2c_mst_fo = analog_bus_clock_forced;
    MODEM_LPCON.clk_conf.clk_i2c_mst_en = analog_bus_clock;
    regi2c_ctrl_ll_master_configure_clock();
}

/* One core runs here, before the scheduler: no lock. */
void __wrap_esp_perip_clk_init(void)
{
    reset_modem();
    __real_esp_perip_clk_init();
}
