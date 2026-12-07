/*
 * zrh-zbbp: the SONOFF Zigbee Bridge Pro's ESP-PSRAM16H (AP Memory's APS1604M, quad SPI, chip
 * select GPIO18 and clock GPIO5) brought up from a known state at every boot
 * (docs/zbbridge-pro.md, "Known issues").
 *
 * ESP-IDF v5.5.1's classic-ESP32 driver (components/esp_psram/esp32/esp_psram_impl_quad.c,
 * esp_psram_impl_enable) sends "exit quad mode" (0xF5 in QPI), reads the ID in SPI mode, enters
 * quad mode (0x35) and sets the cache up. It never resets the chip (0x66, 0x99), unlike the
 * ESP32-S2/S3 drivers (psram_reset_mode), and a software reset does not power the chip off: a
 * chip that kept a changed state from before the reset answers its ID and fails every quad
 * access. The field log after the updater's software reset: "Found 2MB PSRAM device", then
 * "SPI SRAM memory test fail. 65536/65536 writes failed" and abort() in cpu_start; the same
 * image passed the test after every power-on.
 *
 * Linked with --wrap (firmware/zbbp/build.rs):
 *
 * - esp_psram_impl_enable: ESP-IDF's bring-up, the chip's reset (0xF5 in QPI, then 0x66 and
 *   0x99 in SPI mode, as the S3 driver's psram_reset_mode), ESP-IDF's bring-up again. A quad
 *   write and read back of four 32-byte blocks through SPI1, before and after the reset (the
 *   driver's own spi_user_psram_write/read), is logged only: ESP-IDF's memory test decides.
 * - esp_psram_extram_test: ESP-IDF aborts when its memory test fails. The boot that follows
 *   within seconds (the same image restarted: a valid image boots again, one on trial goes back
 *   to the updater instead) leaves the PSRAM off (CONFIG_SPIRAM_IGNORE_NOTFOUND: the console and
 *   the firmware's no-PSRAM page) rather than abort again at every restart until a power-cycle.
 */

#include <stdbool.h>
#include <stdint.h>

#include "esp_attr.h"
#include "esp_err.h"
#include "esp_log.h"
#include "esp_rom_sys.h"
#include "soc/dport_access.h"
#include "soc/dport_reg.h"
#include "soc/rtc.h"
#include "soc/spi_reg.h"

/* ESP-IDF's, renamed by --wrap. */
esp_err_t __real_esp_psram_impl_enable(void);
bool __real_esp_psram_extram_test(void);
esp_err_t __wrap_esp_psram_impl_enable(void);
bool __wrap_esp_psram_extram_test(void);

/* The GPIO matrix's extra input delay, set by the driver's bring-up (psram_gpio_config: the
 * entry of SPI1, its _SPI_FLASH_PORT, is its extra_dummy in every speed mode). */
extern uint8_t g_rom_spiflash_dummy_len_plus[];

static const char *TAG = "zbbp_psram";

/* SPI1 with the PSRAM's chip select CS1, as the driver's PSRAM_SPI_1. */
#define PSRAM_SPI 1

#define CMD_QUAD_WRITE 0x38u
#define CMD_QUAD_READ 0xEBu
/* Wait cycles of a quad read (the driver's PSRAM_FAST_READ_QUAD_DUMMY + 1). */
#define QUAD_READ_WAIT 6
#define CMD_EXIT_QUAD 0xF5u
#define CMD_RESET_ENABLE 0x66u
#define CMD_RESET 0x99u

#define BLOCK_WORDS 8
#define CHECK_WORDS (4 * BLOCK_WORDS)
/* 32-byte blocks in both halves of the 2 MB (and at their ends), none across a page. */
static const uint32_t CHECK_BLOCKS[4] = {0x000000, 0x0FFFE0, 0x100000, 0x1FFFE0};

/* A boot within this long after a failed memory test is the same image restarted. */
#define RESTART_WINDOW_S 5
#define FAILED_MAGIC 0x50535246u

/* Magic, its complement, the RTC time of the failed test (slow clock cycles, low and high). */
static RTC_NOINIT_ATTR uint32_t s_failed[4];

typedef struct {
    /* Sent first, most significant bit first: a command in its top byte. */
    uint32_t addr;
    uint8_t addr_bits;
    uint32_t *data;
    uint16_t data_bits;
    bool rx;
    /* Cycles between the address and the data. */
    uint8_t dummy;
    /* Address and data on the four lines (QPI), else on one. */
    bool quad;
} xfer_t;

/* One user transaction of SPI1 on the PSRAM's chip select, the flash's off: the driver's
 * psram_cmd_config, psram_cmd_recv_start and psram_cmd_end in one, in IRAM as the latter. */
static void IRAM_ATTR spi1_xfer(const xfer_t *x)
{
    const int n = PSRAM_SPI;
    while (READ_PERI_REG(SPI_CMD_REG(n)) & SPI_USR) {
    }
    const uint32_t user = READ_PERI_REG(SPI_USER_REG(n));
    const uint32_t user1 = READ_PERI_REG(SPI_USER1_REG(n));
    const uint32_t user2 = READ_PERI_REG(SPI_USER2_REG(n));
    const uint32_t read_mode = READ_PERI_REG(SPI_CTRL_REG(n)) & (SPI_FREAD_DIO_M | SPI_FREAD_DUAL_M | SPI_FREAD_QUAD_M | SPI_FREAD_QIO_M);

    CLEAR_PERI_REG_MASK(SPI_USER_REG(n), SPI_USR_COMMAND);
    SET_PERI_REG_BITS(SPI_USER2_REG(n), SPI_USR_COMMAND_BITLEN, 0, SPI_USR_COMMAND_BITLEN_S);
    if (x->addr_bits) {
        SET_PERI_REG_BITS(SPI_USER1_REG(n), SPI_USR_ADDR_BITLEN, x->addr_bits - 1, SPI_USR_ADDR_BITLEN_S);
        SET_PERI_REG_MASK(SPI_USER_REG(n), SPI_USR_ADDR);
        WRITE_PERI_REG(SPI_ADDR_REG(n), x->addr);
    } else {
        CLEAR_PERI_REG_MASK(SPI_USER_REG(n), SPI_USR_ADDR);
        SET_PERI_REG_BITS(SPI_USER1_REG(n), SPI_USR_ADDR_BITLEN, 0, SPI_USR_ADDR_BITLEN_S);
    }
    const int words = (x->data_bits + 31) / 32;
    for (int i = 0; i < 16; i++) {
        WRITE_PERI_REG(SPI_W0_REG(n) + i * 4, (!x->rx && i < words) ? x->data[i] : 0);
    }
    if (x->data_bits && !x->rx) {
        SET_PERI_REG_MASK(SPI_USER_REG(n), SPI_USR_MOSI);
        SET_PERI_REG_BITS(SPI_MOSI_DLEN_REG(n), SPI_USR_MOSI_DBITLEN, x->data_bits - 1, SPI_USR_MOSI_DBITLEN_S);
    } else {
        CLEAR_PERI_REG_MASK(SPI_USER_REG(n), SPI_USR_MOSI);
        SET_PERI_REG_BITS(SPI_MOSI_DLEN_REG(n), SPI_USR_MOSI_DBITLEN, 0, SPI_USR_MOSI_DBITLEN_S);
    }
    if (x->data_bits && x->rx) {
        SET_PERI_REG_MASK(SPI_USER_REG(n), SPI_USR_MISO);
        SET_PERI_REG_BITS(SPI_MISO_DLEN_REG(n), SPI_USR_MISO_DBITLEN, x->data_bits - 1, SPI_USR_MISO_DBITLEN_S);
    } else {
        CLEAR_PERI_REG_MASK(SPI_USER_REG(n), SPI_USR_MISO);
        SET_PERI_REG_BITS(SPI_MISO_DLEN_REG(n), SPI_USR_MISO_DBITLEN, 0, SPI_USR_MISO_DBITLEN_S);
    }
    if (x->dummy) {
        SET_PERI_REG_MASK(SPI_USER_REG(n), SPI_USR_DUMMY);
        SET_PERI_REG_BITS(SPI_USER1_REG(n), SPI_USR_DUMMY_CYCLELEN_V, x->dummy - 1, SPI_USR_DUMMY_CYCLELEN_S);
    } else {
        CLEAR_PERI_REG_MASK(SPI_USER_REG(n), SPI_USR_DUMMY);
        SET_PERI_REG_BITS(SPI_USER1_REG(n), SPI_USR_DUMMY_CYCLELEN_V, 0, SPI_USR_DUMMY_CYCLELEN_S);
    }

    CLEAR_PERI_REG_MASK(SPI_PIN_REG(n), SPI_CS1_DIS_M);
    SET_PERI_REG_MASK(SPI_PIN_REG(n), SPI_CS0_DIS_M);
    CLEAR_PERI_REG_MASK(SPI_USER_REG(n), SPI_FWRITE_QIO | SPI_FWRITE_DIO | SPI_FWRITE_QUAD | SPI_FWRITE_DUAL);
    CLEAR_PERI_REG_MASK(SPI_CTRL_REG(n), SPI_FREAD_QIO_M | SPI_FREAD_QUAD_M | SPI_FREAD_DUAL_M | SPI_FREAD_DIO_M);
    if (x->quad) {
        SET_PERI_REG_MASK(SPI_USER_REG(n), SPI_FWRITE_QIO);
        SET_PERI_REG_MASK(SPI_CTRL_REG(n), SPI_FREAD_QIO_M);
    }
    /* The cache's SPI0 idle, then SPI1 on the bus. */
    while (READ_PERI_REG(SPI_EXT2_REG(0)) != 0) {
    }
    DPORT_SET_PERI_REG_MASK(DPORT_HOST_INF_SEL_REG, 1 << 14);
    SET_PERI_REG_MASK(SPI_CMD_REG(n), SPI_USR);
    while (READ_PERI_REG(SPI_CMD_REG(n)) & SPI_USR) {
    }
    DPORT_CLEAR_PERI_REG_MASK(DPORT_HOST_INF_SEL_REG, 1 << 14);

    CLEAR_PERI_REG_MASK(SPI_CTRL_REG(n), SPI_FREAD_QIO_M | SPI_FREAD_QUAD_M | SPI_FREAD_DUAL_M | SPI_FREAD_DIO_M);
    SET_PERI_REG_MASK(SPI_CTRL_REG(n), read_mode);
    SET_PERI_REG_MASK(SPI_PIN_REG(n), SPI_CS1_DIS_M);
    CLEAR_PERI_REG_MASK(SPI_PIN_REG(n), SPI_CS0_DIS_M);
    if (x->rx) {
        for (int i = 0; i < words; i++) {
            x->data[i] = READ_PERI_REG(SPI_W0_REG(n) + i * 4);
        }
    }
    WRITE_PERI_REG(SPI_USER_REG(n), user);
    WRITE_PERI_REG(SPI_USER1_REG(n), user1);
    WRITE_PERI_REG(SPI_USER2_REG(n), user2);
}

static uint32_t pattern(uint32_t addr, int i)
{
    return 0x5AA5C33Cu ^ (addr + 4u * (uint32_t)i) ^ ((uint32_t)i << 28);
}

/* Writes the check blocks in quad mode, reads them back: the words read wrong (the chip in quad
 * mode, as ESP-IDF's bring-up leaves it). */
static int quad_check(uint32_t *first_bad)
{
    const uint8_t wait = QUAD_READ_WAIT + g_rom_spiflash_dummy_len_plus[1];
    uint32_t buf[BLOCK_WORDS];
    for (int b = 0; b < 4; b++) {
        for (int i = 0; i < BLOCK_WORDS; i++) {
            buf[i] = pattern(CHECK_BLOCKS[b], i);
        }
        const xfer_t w = {.addr = (CMD_QUAD_WRITE << 24) | CHECK_BLOCKS[b], .addr_bits = 32, .data = buf, .data_bits = 32 * BLOCK_WORDS, .quad = true};
        spi1_xfer(&w);
    }
    int bad = 0;
    for (int b = 0; b < 4; b++) {
        const xfer_t r = {.addr = (CMD_QUAD_READ << 24) | CHECK_BLOCKS[b], .addr_bits = 32, .data = buf, .data_bits = 32 * BLOCK_WORDS, .rx = true, .dummy = wait, .quad = true};
        spi1_xfer(&r);
        for (int i = 0; i < BLOCK_WORDS; i++) {
            if (buf[i] != pattern(CHECK_BLOCKS[b], i)) {
                if (bad++ == 0) {
                    *first_bad = CHECK_BLOCKS[b] + 4u * (uint32_t)i;
                }
            }
        }
    }
    return bad;
}

/* Back to SPI mode and the chip's defaults (its mode register, burst length toggle), from quad
 * mode or SPI mode. */
static void chip_reset(void)
{
    uint32_t exit_quad = CMD_EXIT_QUAD;
    const xfer_t exit = {.data = &exit_quad, .data_bits = 8, .quad = true};
    spi1_xfer(&exit);
    const xfer_t enable = {.addr = CMD_RESET_ENABLE << 24, .addr_bits = 8};
    spi1_xfer(&enable);
    const xfer_t reset = {.addr = CMD_RESET << 24, .addr_bits = 8};
    spi1_xfer(&reset);
    esp_rom_delay_us(100);
}

/* Whether ESP-IDF's memory test failed at the boot right before this one (and forgets it). */
static bool failed_just_before(uint32_t *ms_ago)
{
    const bool marked = s_failed[0] == FAILED_MAGIC && s_failed[1] == ~FAILED_MAGIC;
    const uint64_t then = ((uint64_t)s_failed[3] << 32) | s_failed[2];
    s_failed[0] = 0;
    s_failed[1] = 0;
    if (!marked) {
        return false;
    }
    const uint64_t now = rtc_time_get();
    const uint64_t hz = rtc_clk_slow_freq_get_hz();
    if (hz == 0 || now < then || now - then >= RESTART_WINDOW_S * hz) {
        return false;
    }
    *ms_ago = (uint32_t)((now - then) * 1000 / hz);
    return true;
}

esp_err_t __wrap_esp_psram_impl_enable(void)
{
    /* ESP-IDF calls again (esp_psram_init) when the first call failed. */
    static esp_err_t s_off = ESP_OK;
    if (s_off != ESP_OK) {
        return s_off;
    }
    uint32_t ms_ago = 0;
    if (failed_just_before(&ms_ago)) {
        ESP_EARLY_LOGE(TAG, "the PSRAM failed ESP-IDF's memory test at the boot %u ms before this one, after its reset: "
                       "it stays off for this boot; power-cycle the board (a reset does not power it off)", (unsigned)ms_ago);
        s_off = ESP_ERR_INVALID_STATE;
        return s_off;
    }
    const int reason = (int)esp_rom_get_reset_reason(0);
    uint32_t first_bad = 0;
    int before = -1;
    esp_err_t err = __real_esp_psram_impl_enable();
    if (err == ESP_OK) {
        before = quad_check(&first_bad);
        if (before) {
            ESP_EARLY_LOGW(TAG, "after ESP-IDF's bring-up (reset reason %d) %d of %d words read back wrong, the first at 0x%06x: "
                           "resetting the chip", reason, before, CHECK_WORDS, (unsigned)first_bad);
        }
    } else {
        ESP_EARLY_LOGW(TAG, "ESP-IDF's bring-up failed (0x%x, reset reason %d): resetting the chip", (unsigned)err, reason);
    }
    chip_reset();
    err = __real_esp_psram_impl_enable();
    if (err != ESP_OK) {
        ESP_EARLY_LOGE(TAG, "ESP-IDF's bring-up after the chip's reset failed (0x%x)", (unsigned)err);
        s_off = err;
        return err;
    }
    const int after = quad_check(&first_bad);
    if (after) {
        ESP_EARLY_LOGE(TAG, "after the chip's reset %d of %d words read back wrong, the first at 0x%06x (ESP-IDF's memory test follows)",
                       after, CHECK_WORDS, (unsigned)first_bad);
    } else if (before != 0) {
        ESP_EARLY_LOGW(TAG, "after the chip's reset all %d words read back right: the reset cleared what the chip had kept", CHECK_WORDS);
    } else {
        ESP_EARLY_LOGI(TAG, "reset and brought up again (reset reason %d): quad check passed before and after", reason);
    }
    return ESP_OK;
}

bool __wrap_esp_psram_extram_test(void)
{
    const bool ok = __real_esp_psram_extram_test();
    if (!ok) {
        const uint64_t now = rtc_time_get();
        s_failed[2] = (uint32_t)now;
        s_failed[3] = (uint32_t)(now >> 32);
        s_failed[1] = ~FAILED_MAGIC;
        s_failed[0] = FAILED_MAGIC;
        ESP_EARLY_LOGE(TAG, "PSRAM failed after the chip's reset: if this image starts again within %d s, it leaves the PSRAM off "
                       "until a power-cycle instead of stopping here again", RESTART_WINDOW_S);
    }
    return ok;
}
