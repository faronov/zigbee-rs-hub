//! Platform glue: boot report (chip, reset reason, memory, partition
//! table, running slot, straps) and the memory report.

use std::ffi::CStr;

use esp_idf_svc::sys;
#[cfg(feature = "files")]
use hub_core::layout::dongle_files;
use hub_core::layout::{self, Part, Verdict};
use hub_core::profile::{BoardProfile, Ethernet, HostChip, Strap};
use hub_core::resources::Resources;

/// Where the ESP32's VDD_SDIO (flash and PSRAM supply) voltage comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SdioVoltage {
    /// The MTDI (GPIO12) strap at reset: low = 3.3 V, high = 1.8 V.
    Strap,
    /// eFuse: 3.3 V, strap ignored.
    Forced33,
    /// eFuse: 1.8 V, strap ignored.
    Forced18,
    /// eFuse: internal regulator off (flash on VDD3P3_RTC), strap ignored.
    ForcedOff,
}

/// The VDD_SDIO eFuses (ESP32 BLK0: XPD_SDIO_REG bit 14, XPD_SDIO_TIEH bit
/// 15, SDIO_FORCE bit 16 of EFUSE_BLK0_RDATA4_REG, 0x3FF5A010).
pub fn vdd_sdio(chip: HostChip) -> SdioVoltage {
    if chip != HostChip::Esp32 {
        return SdioVoltage::Forced33;
    }
    let w = unsafe { core::ptr::read_volatile(0x3FF5_A010 as *const u32) };
    match (w & (1 << 16) != 0, w & (1 << 14) != 0, w & (1 << 15) != 0) {
        (false, _, _) => SdioVoltage::Strap,
        (true, false, _) => SdioVoltage::ForcedOff,
        (true, true, true) => SdioVoltage::Forced33,
        (true, true, false) => SdioVoltage::Forced18,
    }
}

/// The strapping pins the board uses and what protects them.
pub fn strapping_report(board: &BoardProfile) -> Vec<String> {
    let sdio = vdd_sdio(board.host);
    let phy_power = match board.ethernet {
        Ethernet::Rmii { power: Some(o), .. } => Some(o.gpio),
        _ => None,
    };
    board
        .straps()
        .map(|s| match s {
            Strap::FlashVoltage(g) if sdio == SdioVoltage::Strap && phy_power == Some(g) => format!(
                "GPIO{g} (MTDI) selects the flash/PSRAM voltage at reset (no eFuse override): the Ethernet PHY's \
                 power, high from the Ethernet start on; it must be low at every reset (docs/lilygo-t-eth.md)"
            ),
            Strap::FlashVoltage(g) if sdio == SdioVoltage::Strap => format!(
                "GPIO{g} (MTDI) selects the flash/PSRAM voltage at reset (no eFuse override): driven low from \
                 the first instructions, high only during an NCP bootloader entry"
            ),
            Strap::FlashVoltage(g) => format!("GPIO{g} (MTDI): VDD_SDIO fixed by eFuse ({sdio:?}), strap ignored"),
            Strap::DownloadMode(g) => format!("GPIO{g}: input only (low at reset = ROM download mode)"),
            Strap::Benign(g) => format!("GPIO{g}: strapping pin, released at reset"),
        })
        .collect()
}

fn reset_reason() -> &'static str {
    match unsafe { sys::esp_reset_reason() } {
        sys::esp_reset_reason_t_ESP_RST_POWERON => "power-on",
        sys::esp_reset_reason_t_ESP_RST_EXT => "external pin",
        sys::esp_reset_reason_t_ESP_RST_SW => "software",
        sys::esp_reset_reason_t_ESP_RST_PANIC => "panic",
        sys::esp_reset_reason_t_ESP_RST_INT_WDT => "interrupt watchdog",
        sys::esp_reset_reason_t_ESP_RST_TASK_WDT => "task watchdog",
        sys::esp_reset_reason_t_ESP_RST_WDT => "other watchdog",
        sys::esp_reset_reason_t_ESP_RST_DEEPSLEEP => "deep sleep",
        sys::esp_reset_reason_t_ESP_RST_BROWNOUT => "brownout",
        _ => "other",
    }
}

fn label(p: *const sys::esp_partition_t) -> String {
    if p.is_null() {
        return "-".into();
    }
    let p = unsafe { &*p };
    format!("{} @0x{:06X}", unsafe { CStr::from_ptr(p.label.as_ptr()) }.to_string_lossy(), p.address)
}

/// The partition table has `otadata`. Without it (the lite edition's
/// 0.5.0 interim table) the app runs from `factory` and ESP-IDF's OTA calls
/// that read it (`esp_ota_get_boot_partition`,
/// `esp_ota_mark_app_valid_cancel_rollback`) only log `not found otadata`
/// as an error: they are not made.
pub fn has_otadata() -> bool {
    !unsafe {
        sys::esp_partition_find_first(
            sys::esp_partition_type_t_ESP_PARTITION_TYPE_DATA,
            sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_DATA_OTA,
            core::ptr::null(),
        )
    }
    .is_null()
}

/// Detected flash size, the partition table and its verdict
/// (`hub_core::layout`: the Dongle-M's stock table is `Foreign`, i.e. no
/// `hubdata`).
pub fn partitions() -> (u32, Vec<String>, Verdict) {
    let mut size = 0u32;
    unsafe { sys::esp_flash_get_size(core::ptr::null_mut(), &mut size) };
    let mut labels = Vec::new();
    let mut raw = Vec::new();
    unsafe {
        let mut it = sys::esp_partition_find(
            sys::esp_partition_type_t_ESP_PARTITION_TYPE_ANY,
            sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_ANY,
            core::ptr::null(),
        );
        while !it.is_null() {
            let p = &*sys::esp_partition_get(it);
            labels.push(CStr::from_ptr(p.label.as_ptr()).to_string_lossy().into_owned());
            raw.push((p.type_ == sys::esp_partition_type_t_ESP_PARTITION_TYPE_APP, p.subtype as u8, p.address, p.size));
            it = sys::esp_partition_next(it);
        }
    }
    let parts: Vec<Part<'_>> = labels
        .iter()
        .zip(&raw)
        .map(|(label, &(app, subtype, offset, size))| Part { label, app, subtype, offset, size })
        .collect();
    let verdict = layout::check(size, &parts);
    let lines = parts
        .iter()
        .map(|p| format!("{:<9} {} 0x{:02X} 0x{:06X} {:>5} KiB", p.label, if p.app { "app " } else { "data" }, p.subtype, p.offset, p.size / 1024))
        .collect();
    (size, lines, verdict)
}

/// `esp_chip_info_t` (`esp_chip_info.h`, not in esp-idf-sys's bindings).
#[repr(C)]
struct ChipInfo {
    model: u32,
    features: u32,
    /// Major * 100 + minor.
    revision: u16,
    cores: u8,
}

unsafe extern "C" {
    fn esp_chip_info(out: *mut ChipInfo);
}

#[cfg(feature = "files")]
fn files_text() -> String {
    match crate::files::status() {
        Ok(st) => format!("files ({} KiB): {}", dongle_files::SIZE / 1024, st.describe()),
        Err(e) => format!("files: {e}"),
    }
}

/// The running image's `CONFIG_APP_PROJECT_VER` split at its version:
/// `zrh-donglem-0.3.0` → (`zrh-donglem`, `0.3.0`).
fn app_project_version() -> (String, String) {
    let desc = unsafe { &*sys::esp_app_get_description() };
    let v = unsafe { CStr::from_ptr(desc.version.as_ptr()) }.to_string_lossy().into_owned();
    let start = v.char_indices().find(|&(i, c)| c.is_ascii_digit() && (i == 0 || v[..i].ends_with('-'))).map(|(i, _)| i);
    match start {
        Some(i) => (v[..i].trim_end_matches('-').to_owned(), v[i..].to_owned()),
        None => (String::new(), v),
    }
}

/// The running image's version (`zrh-donglem-0.3.0` → `0.3.0`): the release
/// version, which this library crate's own version is not.
pub fn app_version() -> String {
    app_project_version().1
}

/// The running image's family (`zrh-donglem-0.3.0` → `zrh-donglem`): the
/// self-update takes images of the same family only.
pub fn app_family() -> String {
    app_project_version().0
}

/// The boot report (log and `info`).
pub fn boot_report(board: &BoardProfile) -> Vec<String> {
    let mut out = Vec::new();
    let mut chip = ChipInfo { model: 0, features: 0, revision: 0, cores: 0 };
    unsafe { esp_chip_info(&mut chip) };
    let mut mac = [0u8; 6];
    unsafe { sys::esp_efuse_mac_get_default(mac.as_mut_ptr()) };
    let desc = unsafe { &*sys::esp_app_get_description() };
    let text = |b: &[core::ffi::c_char]| unsafe { CStr::from_ptr(b.as_ptr()) }.to_string_lossy().into_owned();
    out.push(format!(
        "app {} (ESP-IDF {}), chip model {} package {} rev v{}.{}, {} cores, MAC {}, reset: {}",
        text(&desc.version),
        text(&desc.idf_ver),
        chip.model,
        unsafe { sys::esp_efuse_get_pkg_ver() },
        chip.revision / 100,
        chip.revision % 100,
        chip.cores,
        mac.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":"),
        reset_reason()
    ));
    let psram = unsafe { sys::heap_caps_get_total_size(sys::MALLOC_CAP_SPIRAM) };
    let r = Resources::for_psram(psram);
    out.push(format!("memory mode {} ({} KiB PSRAM; the board has {} KiB)", r.memory_mode(), psram / 1024, board.memory.psram / 1024));
    let (size, parts, verdict) = partitions();
    out.push(format!(
        "flash {} KiB, table {:?}, running {}, boot {}",
        size / 1024,
        verdict,
        label(unsafe { sys::esp_ota_get_running_partition() }),
        if has_otadata() { label(unsafe { sys::esp_ota_get_boot_partition() }) } else { "factory (no otadata)".into() }
    ));
    out.extend(parts.into_iter().map(|p| format!("  {p}")));
    #[cfg(feature = "files")]
    {
        out.push(crate::slots::ota0_text());
        out.push(files_text());
    }
    #[cfg(feature = "hubdata")]
    out.push(crate::hubdata::describe());
    out.extend(strapping_report(board).into_iter().map(|s| format!("strap: {s}")));
    if let Some(g) = crate::lines::psram_cs() {
        out.push(format!("GPIO{g}: also the in-package PSRAM's chip select (PSRAM unused): driven low only with the flash bus idle"));
    }
    out
}

/// Free heap, largest block, internal (and its byte-accessible part where
/// that is less: the classic ESP32 with PSRAM) and PSRAM (and the Rust heap
/// of a no-PSRAM image).
pub fn memory_report() -> String {
    let caps = zrh_espapp::logs::INTERNAL_ALL_CAPS;
    let mut s = unsafe {
        let internal = sys::heap_caps_get_free_size(caps);
        let largest = sys::heap_caps_get_largest_free_block(caps);
        let min = sys::heap_caps_get_minimum_free_size(caps);
        let psram = sys::heap_caps_get_free_size(sys::MALLOC_CAP_SPIRAM);
        let psram_total = sys::heap_caps_get_total_size(sys::MALLOC_CAP_SPIRAM);
        format!(
            "heap: internal free {} KiB (min {} KiB, largest block {} KiB), PSRAM free {} / {} KiB",
            internal / 1024,
            min / 1024,
            largest / 1024,
            psram / 1024,
            psram_total / 1024
        )
    };
    let (dram, dram_largest) = zrh_espapp::logs::dram_heap();
    if caps != zrh_espapp::logs::DRAM_CAPS {
        s += &format!(", byte-accessible {} KiB (largest block {} KiB)", dram / 1024, dram_largest / 1024);
    }
    if let Some((count, bytes)) = zrh_espapp::alloc::psram_fallbacks()
        && count > 0
    {
        s += &format!(", {count} allocations PSRAM could not take ({} KiB internal)", bytes / 1024);
    }
    if let Some((live, peak, blocks)) = zrh_espapp::alloc::rust_heap() {
        s += &format!(", Rust heap {} KiB in {blocks} blocks (peak {} KiB)", live / 1024, peak / 1024);
    }
    #[cfg(esp_idf_esp32_iram_as_8bit_accessible_memory)]
    {
        let i = zrh_espapp::iram::stats();
        s += &format!(", IRAM heap free {} / {} KiB (min {} KiB, largest block {} KiB)", i.free / 1024, i.total / 1024, i.min_free / 1024, i.largest_block / 1024);
    }
    s
}

/// `mem` on the console: the internal heap in bytes (free, minimum since
/// boot or `mem reset`, largest block, by capability), the Rust heap.
pub fn mem_text() -> String {
    let caps = |c: u32| unsafe { (sys::heap_caps_get_free_size(c), sys::heap_caps_get_total_size(c)) };
    let mut info = sys::multi_heap_info_t::default();
    unsafe { sys::heap_caps_get_info(&mut info, sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_8BIT) };
    let (dram, dram_total) = caps(sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_8BIT);
    let (dma, _) = caps(sys::MALLOC_CAP_DMA);
    let (exec, exec_total) = caps(sys::MALLOC_CAP_EXEC);
    let mut s = format!(
        "internal 8-bit: free {dram} of {dram_total} B, min {} B, largest {} B, {} allocated in {} blocks, {} free blocks\r\n\
         DMA-capable free {dma} B; IRAM (32-bit only) free {exec} of {exec_total} B\r\n",
        unsafe { sys::heap_caps_get_minimum_free_size(sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_8BIT) },
        info.largest_free_block,
        info.total_allocated_bytes,
        info.allocated_blocks,
        info.free_blocks,
    );
    if let Some((live, peak, blocks)) = zrh_espapp::alloc::rust_heap() {
        s += &format!("Rust heap: {live} B in {blocks} blocks, peak {peak} B\r\n");
    }
    #[cfg(esp_idf_esp32_iram_as_8bit_accessible_memory)]
    {
        let i = zrh_espapp::iram::stats();
        s += &format!(
            "IRAM heap (Rust data): free {} of {} B, min {} B, largest {} B; {} blocks ({} B) went to DRAM instead\r\n",
            i.free, i.total, i.min_free, i.largest_block, i.to_dram.0, i.to_dram.1
        );
    }
    s
}
