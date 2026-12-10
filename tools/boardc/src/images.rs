//! The image layer (RFC 0001, §5.2, PR 5): `boards/images/*.toml` resolved
//! against their board, chip and layout into what the release tools and the
//! builds need ([`ImagePlan`]), written to [`IMAGES_JSON`] for the Python
//! tools and CI.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::model::*;
use crate::{Defs, Finding, Severity, const_name, with_variant};

/// Where the resolved images go, relative to the registry (`boards/`).
pub const IMAGES_JSON: &str = "generated/images.json";

/// An image resolved against its board, host chip and layout: every fact a
/// release tool or a build needs, none to look up elsewhere.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImagePlan {
    /// The release manifest's board id (the update channel).
    pub id: String,
    pub firmware: String,
    pub board: String,
    /// The board's module variant, if not its `host`.
    pub variant: Option<String>,
    /// The board's `hub_core::profile` constant.
    pub profile: String,
    pub edition: &'static str,
    pub title: String,
    pub radio: Option<String>,
    pub features: Vec<String>,
    pub experimental: bool,
    /// The board's status says a unit ran the hub (`hil-qualified` or
    /// `field-tested`): the web flasher asks before installing otherwise
    /// (RFC 0001 decision Q2).
    pub hardware_tested: bool,
    pub hardware_status: Option<String>,
    pub web_install: bool,
    pub usb_erase: bool,
    pub note: Option<String>,
    pub connect: Option<String>,
    pub connect_steps: Vec<String>,
    pub requires_feature: Option<String>,
    pub flasher: Option<FlasherPlan>,
    /// ESP-IDF target (`esp32`).
    pub chip: String,
    /// ESP Web Tools' `chipFamily` (`ESP32`, `ESP32-S3`).
    pub chip_family: String,
    pub rust_target: String,
    /// The image header's flash settings, as esptool spells them.
    pub flash: FlashPlan,
    /// The PSRAM mode the image is built for; `None`: none, or none usable.
    pub psram: Option<&'static str>,
    pub layout: String,
    pub csv: String,
    pub app_partition: String,
    pub app_offset: u32,
    /// The app partition's size: the largest app image.
    pub max_app: u32,
    pub min_rev_full: u32,
    #[serde(rename = "crate")]
    pub krate: String,
    /// The Cargo package and binary.
    pub package: String,
    pub cargo_features: Vec<String>,
    pub default_features: bool,
    /// `tools/build-hub-firmware.sh --layout` that builds the app.
    pub script: Option<String>,
    /// The ESP-IDF build's flash size where the header's is written at
    /// packaging (`4MB`).
    pub idf_flash: Option<String>,
    /// The image whose boot files and updater this one ships.
    pub shares: Option<String>,
    /// The image whose ESP-IDF bootloader this one ships.
    pub bootloader_from: Option<String>,
    pub target_dir: String,
    /// The sdkconfig defaults files in order: the image's, then its board
    /// fragment ([`board_sdkconfig`], last: the hardware settings win).
    pub sdkconfig: Vec<String>,
    /// A separate PSRAM chip's pins, where not ESP-IDF's defaults.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub psram_pins: Option<PsramPins>,
    pub updater: Option<UpdaterPlan>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FlashPlan {
    /// `16MB`.
    pub size: String,
    /// `dio`.
    pub mode: &'static str,
    /// `40m`.
    pub freq: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FlasherPlan {
    pub embedded_psram_mb: Vec<u32>,
    pub size_group: Option<String>,
    pub size_group_title: Option<String>,
    pub improv_wait_s: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdaterPlan {
    #[serde(rename = "crate")]
    pub krate: String,
    pub build: String,
    pub features: Vec<String>,
    pub target_dir: String,
    pub partition: String,
    pub offset: u32,
    pub max_app: u32,
    pub suffix: String,
}

fn edition(e: Edition) -> &'static str {
    match e {
        Edition::Full => "full",
        Edition::Lite => "lite",
        Edition::Matter => "matter",
        Edition::Devtools => "devtools",
    }
}

fn flash_mode(m: FlashMode) -> &'static str {
    match m {
        FlashMode::Qio => "qio",
        FlashMode::Qout => "qout",
        FlashMode::Dio => "dio",
        FlashMode::Dout => "dout",
    }
}

/// ESP Web Tools' `chipFamily` of an ESP-IDF target: `esp32` → `ESP32`,
/// `esp32s3` → `ESP32-S3`.
pub fn chip_family(idf_target: &str) -> String {
    let up = idf_target.to_uppercase();
    match up.strip_prefix("ESP32") {
        Some(rest) if !rest.is_empty() => format!("ESP32-{rest}"),
        _ => up,
    }
}

impl Defs {
    /// The image resolved against its board, host chip and layout.
    pub fn plan(&self, img: &Image) -> Result<ImagePlan, String> {
        let board = self
            .boards
            .get(&img.board)
            .ok_or_else(|| format!("unknown board {:?}", img.board))?;
        let fitted;
        let b = match &img.variant {
            None => board,
            Some(v) => {
                let v = board
                    .variants
                    .iter()
                    .find(|x| &x.id == v)
                    .ok_or_else(|| format!("board {:?} has no variant {v:?}", board.id))?;
                fitted = with_variant(board, v);
                &fitted
            }
        };
        let chip = self
            .chips
            .get(&b.host.chip)
            .ok_or_else(|| format!("unknown host chip {:?}", b.host.chip))?;
        let (Some(idf), Some(rust)) = (&chip.idf_target, &chip.rust_target) else {
            return Err(format!(
                "host chip {:?} has no idf_target or rust_target",
                chip.id
            ));
        };
        let layout = self
            .layouts
            .get(&b.host.layout)
            .ok_or_else(|| format!("unknown layout {:?}", b.host.layout))?;
        let part = |name: &str, what: &str| {
            layout
                .partitions
                .iter()
                .find(|p| p.name == name && p.kind == "app")
                .ok_or_else(|| {
                    format!(
                        "{what} partition {name:?} is not an app partition of layout {:?}",
                        layout.id
                    )
                })
        };
        if !layout.csv.contains(&img.build.csv) {
            return Err(format!(
                "csv {:?} is not one of layout {:?}'s ({:?})",
                img.build.csv, layout.id, layout.csv
            ));
        }
        let app = part(&img.build.app_partition, "app")?;
        // A factory slot is the updater's (the safeboot layouts): an image
        // on such a layout without one could never be updated.
        let factory = layout
            .partitions
            .iter()
            .find(|p| p.kind == "app" && p.subtype == "factory");
        let updater = match &img.updater {
            None if factory.is_some() => {
                return Err(format!(
                    "layout {:?} has an updater slot ({:?}) but the image no updater",
                    layout.id,
                    factory.unwrap().name
                ));
            }
            None => None,
            Some(u) if u.partition == img.build.app_partition => {
                return Err(format!(
                    "the app and the updater share partition {:?}",
                    u.partition
                ));
            }
            Some(u) => {
                let p = part(&u.partition, "updater")?;
                Some(UpdaterPlan {
                    krate: u.krate.clone(),
                    build: u.build.clone(),
                    features: u.features.clone(),
                    target_dir: u.target_dir.clone(),
                    partition: u.partition.clone(),
                    offset: p.offset,
                    max_app: p.size,
                    suffix: u.suffix.clone(),
                })
            }
        };
        let f = &b.host.flash;
        Ok(ImagePlan {
            id: img.id.clone(),
            firmware: img.firmware.clone(),
            board: b.id.clone(),
            variant: img.variant.clone(),
            profile: const_name(b),
            edition: edition(img.edition),
            title: img.title.clone(),
            radio: img.radio.clone(),
            features: img.features.clone(),
            experimental: img.experimental,
            hardware_tested: matches!(board.status, Status::HilQualified | Status::FieldTested),
            hardware_status: img.hardware_status.clone(),
            web_install: img.web_install,
            usb_erase: img.usb_erase,
            note: img.note.clone(),
            connect: img.connect.clone(),
            connect_steps: img.connect_steps.clone(),
            requires_feature: img.requires_feature.clone(),
            flasher: img.flasher.as_ref().map(|x| FlasherPlan {
                embedded_psram_mb: x.embedded_psram_mb.clone(),
                size_group: x.size_group.clone(),
                size_group_title: x.size_group_title.clone(),
                improv_wait_s: x.improv_wait_s,
            }),
            chip: idf.clone(),
            chip_family: chip_family(idf),
            rust_target: rust.clone(),
            flash: FlashPlan {
                size: format!("{}MB", f.size_mb),
                mode: flash_mode(f.mode),
                freq: format!("{}m", f.freq_mhz),
            },
            psram: b
                .host
                .psram
                .as_ref()
                .filter(|p| p.usable)
                .map(|p| match p.mode {
                    PsramMode::Quad => "quad",
                    PsramMode::Octal => "octal",
                }),
            layout: layout.id.clone(),
            csv: img.build.csv.clone(),
            app_partition: img.build.app_partition.clone(),
            app_offset: app.offset,
            max_app: app.size,
            min_rev_full: img.build.min_rev_full,
            krate: img.build.krate.clone(),
            package: img
                .build
                .package
                .clone()
                .unwrap_or_else(|| img.firmware.clone()),
            cargo_features: img.build.cargo_features.clone(),
            default_features: img.build.default_features,
            script: img.build.script.clone(),
            idf_flash: img.build.idf_flash_mb.map(|m| format!("{m}MB")),
            shares: img.build.shares.clone(),
            bootloader_from: img.build.bootloader_from.clone(),
            target_dir: img.build.target_dir.clone(),
            sdkconfig: img.build.sdkconfig.clone(),
            psram_pins: b
                .host
                .psram
                .as_ref()
                .filter(|p| p.usable)
                .and_then(|p| p.pins),
            updater,
        })
        .and_then(|mut p| {
            let (name, _) = board_sdkconfig(&p)?;
            p.sdkconfig.push(format!("boards/{SDKCONFIG_DIR}/{name}"));
            Ok(p)
        })
    }

    pub(crate) fn check_image(&self, img: &Image, f: &mut Vec<Finding>) {
        let mut push = |message: String| {
            f.push(Finding {
                severity: Severity::Error,
                subject: format!("image {}", img.id),
                message,
            })
        };
        if img.schema != 1 {
            push(format!("schema {} (this compiler reads 1)", img.schema));
        }
        if let Err(e) = self.plan(img) {
            push(e);
        }
        if let Some(b) = self.boards.get(&img.board)
            && b.status != Status::HilQualified
            && b.status != Status::FieldTested
            && !img.experimental
        {
            push(format!(
                "board {:?} is {:?}: its image must be experimental",
                b.id, b.status
            ));
        }
        // A firmware name is what an updater and the hub's update check
        // accept (`<firmware>-<version>`): images of one board may share it
        // (an edition, a PSRAM mode), another board's never.
        if let Some(other) = self
            .images
            .values()
            .find(|o| o.board != img.board && o.firmware == img.firmware)
        {
            push(format!(
                "firmware {:?} is also image {:?}'s, for board {:?}: a firmware name belongs to one board",
                img.firmware, other.id, other.board
            ));
        }
        if img.edition == Edition::Devtools && img.requires_feature.is_none() {
            push(
                "a developer edition image names the crate feature it needs (requires_feature)"
                    .into(),
            );
        }
        // The images whose files this one ships: of the same board, not
        // sharing in turn.
        for (what, other) in [
            ("shares", &img.build.shares),
            ("bootloader_from", &img.build.bootloader_from),
        ] {
            let Some(id) = other else { continue };
            let Some(o) = self.images.get(id).filter(|o| o.id != img.id) else {
                push(format!("{what} {id:?}: no such other image"));
                continue;
            };
            if o.board != img.board {
                push(format!(
                    "{what} {id:?}: an image of board {:?}, not {:?}",
                    o.board, img.board
                ));
            }
            if o.build.shares.is_some() || o.build.bootloader_from.is_some() {
                push(format!(
                    "{what} {id:?}: that image ships another's files itself"
                ));
            }
            // Shared boot files: the same table and the same updater.
            if what == "shares"
                && (o.build.csv != img.build.csv
                    || o.updater
                        .as_ref()
                        .map(|u| (&u.build, &u.target_dir, &u.suffix))
                        != img
                            .updater
                            .as_ref()
                            .map(|u| (&u.build, &u.target_dir, &u.suffix)))
            {
                push(format!("shares {id:?}: another partition table or updater"));
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for x in &img.features {
            if !seen.insert(x) {
                push(format!("feature {x:?} listed twice"));
            }
        }
    }
}

/// Every image resolved, sorted by id, as JSON ([`IMAGES_JSON`] under the
/// registry).
/// Deterministic: the same registry gives the same bytes.
pub fn gen_images(defs: &Defs) -> Result<String, String> {
    #[derive(Serialize)]
    struct Out<'a> {
        #[serde(rename = "@generated")]
        generated: &'static str,
        schema: u32,
        images: &'a [ImagePlan],
    }
    let images = defs
        .images
        .values()
        .map(|i| defs.plan(i).map_err(|e| format!("image {}: {e}", i.id)))
        .collect::<Result<Vec<_>, _>>()?;
    let out = Out {
        generated: "by tools/boardc (`cargo run --bin boardc -- gen`) from boards/images/*.toml; do not edit",
        schema: 1,
        images: &images,
    };
    Ok(serde_json::to_string_pretty(&out).map_err(|e| e.to_string())? + "\n")
}

/// Where the board fragments go ([`board_sdkconfig`]), relative to the
/// registry.
pub const SDKCONFIG_DIR: &str = "generated/sdkconfig";

/// An image's board fragment: the sdkconfig settings its hardware fixes,
/// as (file name, settings). The flash chip's size (the ESP-IDF build's:
/// `idf_flash` where the header's is written at packaging), mode and
/// frequency; PSRAM support, the S3's PSRAM mode, the classic ESP32's PSRAM
/// clock (its flash clock: esp_psram_impl_quad.c sets both) and a separate
/// PSRAM chip's pins; the minimum chip revision. The file is named after
/// these settings, so images with the same hardware share it; it comes
/// last in the image's sdkconfig list (RFC 0001 PR 9).
pub fn board_sdkconfig(p: &ImagePlan) -> Result<(String, Vec<String>), String> {
    let size = p.idf_flash.as_ref().unwrap_or(&p.flash.size).to_uppercase();
    let (mode, freq) = (p.flash.mode.to_uppercase(), p.flash.freq.to_uppercase());
    let mut name = format!("{}-{size}-{mode}-{freq}", p.chip).to_lowercase();
    let mut lines = vec![
        format!("CONFIG_ESPTOOLPY_FLASHSIZE_{size}=y"),
        format!("CONFIG_ESPTOOLPY_FLASHMODE_{mode}=y"),
        format!("CONFIG_ESPTOOLPY_FLASHFREQ_{freq}=y"),
    ];
    match (p.psram, p.chip.as_str()) {
        (None, _) => {
            name += "-no-psram";
            lines.push("CONFIG_SPIRAM=n".into());
        }
        (Some(m @ ("quad" | "octal")), "esp32s3") => {
            name += &format!("-{m}");
            lines.push("CONFIG_SPIRAM=y".into());
            if m == "octal" {
                lines.push("# CONFIG_SPIRAM_MODE_QUAD is not set".into());
                lines.push("CONFIG_SPIRAM_MODE_OCT=y".into());
            } else {
                lines.push("CONFIG_SPIRAM_MODE_QUAD=y".into());
            }
        }
        (Some("quad"), "esp32") => {
            name += "-quad";
            lines.push("CONFIG_SPIRAM=y".into());
            lines.push(format!("CONFIG_SPIRAM_SPEED_{freq}=y"));
            if let Some(pins) = p.psram_pins {
                name += &format!("-cs{}-clk{}", pins.cs, pins.clk);
                lines.push(format!("CONFIG_D0WD_PSRAM_CS_IO={}", pins.cs));
                lines.push(format!("CONFIG_D0WD_PSRAM_CLK_IO={}", pins.clk));
            }
        }
        (Some(m), chip) => return Err(format!("no sdkconfig for {m} PSRAM on {chip}")),
    }
    if p.psram_pins.is_some() && p.chip != "esp32" {
        return Err(format!(
            "PSRAM pins on {}: only the classic ESP32's are set",
            p.chip
        ));
    }
    if p.min_rev_full > 0 {
        let (major, minor) = (p.min_rev_full / 100, p.min_rev_full % 100);
        let rev = if minor == 0 {
            format!("{major}")
        } else {
            format!("{major}_{minor}")
        };
        name += &format!("-rev{rev}");
        lines.push(format!("CONFIG_{}_REV_MIN_{rev}=y", p.chip.to_uppercase()));
    }
    Ok((name + ".defaults", lines))
}

/// Every board fragment ([`board_sdkconfig`]) as (file name, text), sorted
/// by name; each names the images built with it.
pub fn gen_sdkconfigs(defs: &Defs) -> Result<Vec<(String, String)>, String> {
    let mut out: BTreeMap<String, (Vec<String>, Vec<String>)> = BTreeMap::new();
    for i in defs.images.values() {
        let p = defs.plan(i).map_err(|e| format!("image {}: {e}", i.id))?;
        let (name, lines) = board_sdkconfig(&p).map_err(|e| format!("image {}: {e}", i.id))?;
        out.entry(name).or_insert((Vec::new(), lines)).0.push(p.id);
    }
    Ok(out
        .into_iter()
        .map(|(name, (images, lines))| {
            let text = format!(
                "# @generated by tools/boardc (`cargo run --bin boardc -- gen`) from boards/: the\n\
                 # hardware settings of {}. Do not edit: change the\n\
                 # board or image file and regenerate. Last in each image's sdkconfig list.\n{}\n",
                images.join(", "),
                lines.join("\n")
            );
            (name, text)
        })
        .collect())
}

/// Where the resource profiles' stacks go, relative to the registry.
pub const RESOURCES_JSON: &str = "generated/resources.json";

/// The resource profiles' (`hub_core::resources::Resources`) task stacks,
/// as JSON ([`RESOURCES_JSON`]): what the stack gates
/// (`tools/check-gateway-stacks.sh`, `tools/check-hub-stacks.sh`) check an
/// image's threads against, read from hub-core itself (RFC 0001, PR 8).
pub fn gen_resources() -> String {
    use hub_core::resources::Resources as R;
    #[derive(Serialize)]
    struct Profile {
        name: &'static str,
        app_stack: usize,
        admin_stack: usize,
        http_stack: usize,
        zrhp_driver_stack: Option<usize>,
        zrhp_lifecycle_stack: Option<usize>,
    }
    #[derive(Serialize)]
    struct Out {
        #[serde(rename = "@generated")]
        generated: &'static str,
        schema: u32,
        profiles: Vec<Profile>,
    }
    let profile = |name, r: R| Profile {
        name,
        app_stack: r.app_stack,
        admin_stack: r.admin_stack,
        http_stack: r.http_stack,
        zrhp_driver_stack: r.zrhp_driver_stack,
        zrhp_lifecycle_stack: r.zrhp_lifecycle_stack,
    };
    let out = Out {
        generated: "by tools/boardc (`cargo run --bin boardc -- gen`) from crates/hub-core/src/resources.rs; do not edit",
        schema: 1,
        profiles: vec![
            profile("psram", R::PSRAM),
            profile("no-psram", R::NO_PSRAM),
            profile("lite", R::LITE),
            profile("lite-znp", R::LITE_ZNP),
            profile("lite-ezsp", R::LITE_EZSP),
            profile("host", R::HOST),
        ],
    };
    serde_json::to_string_pretty(&out).expect("plain data") + "\n"
}
