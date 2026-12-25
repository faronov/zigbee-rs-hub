//! Buffer limits from the memory the module has, detected at boot by every
//! image. PSRAM changes buffering, not Zigbee device support or the flash
//! layout.
//!
//! Without PSRAM: an image built without PSRAM support (the **no-PSRAM
//! profile**, classic ESP32 gateways such as the SMLIGHT SLZB-06,
//! `docs/no-psram.md`) runs the application from internal RAM with the
//! [`Resources::no_psram`] limits; an image built for PSRAM that finds none
//! (the other PSRAM interface, a faulty module) does not start it.
//!
//! The **lite edition** (4 MB classic ESP32 without PSRAM, one network
//! interface at a time, ZRHP only, no MQTT; `docs/lite-edition.md`) has
//! its own limits, [`Resources::LITE`].

/// Limits of one boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resources {
    pub psram_bytes: usize,
    /// Open sockets of the API/web server.
    pub http_sockets: usize,
    /// Stack of the HTTP server's task (page, WebSocket frames).
    pub http_stack: usize,
    /// Whether the web server may close the least recently used socket for
    /// a new connection. Off without PSRAM: an authenticated client (Home
    /// Assistant) keeps its socket and a new connection is refused.
    pub http_lru_purge: bool,
    /// Bytes queued to one WebSocket client before it is closed (a single
    /// message to a client with nothing queued may go past it:
    /// [`ws_admit`]).
    pub ws_client_bytes: usize,
    /// Bytes queued to all WebSocket clients together.
    pub ws_total_bytes: usize,
    /// Bytes of request frames one WebSocket client may have waiting for
    /// the application thread (read, not handled yet; each costs
    /// [`WS_IN_OVERHEAD`] more). Room is reserved before a frame is read:
    /// a client whose next frame would go over this or
    /// [`ws_in_total_bytes`](Self::ws_in_total_bytes) is closed (1013) on
    /// the ESP hubs, and read later on Linux. Holds the largest frame
    /// taken ([`WS_MAX_FRAME`], [`HOST_MAX_MESSAGE`]).
    pub ws_in_client_bytes: usize,
    /// The same for all WebSocket clients together.
    pub ws_in_total_bytes: usize,
    /// Size of the pieces a subscription snapshot is sent in.
    pub snapshot_chunk_bytes: usize,
    /// The decoded built-in definition examples (~90 KB); a flash-backed
    /// catalog and generic device support remain available without them.
    pub builtin_catalog: bool,
    pub mqtt_queue_bytes: usize,
    pub mqtt_devices_bytes: usize,
    /// Optional services start only with enough free internal heap.
    pub heap_guard: bool,
    /// Zigbee OTA images streamed at once from API clients (each holds a
    /// 4 KiB window while a device downloads it).
    pub ota_streams: usize,
    /// The last network map kept for every client (`network/job/result`,
    /// `network/topology` without a scan); a larger one goes only to the
    /// session that asked for it. Below `ws_client_bytes`: the reply may
    /// go to a client with frames queued (30 routers and 50 end devices
    /// make about 77 KB). 0: no map is kept.
    pub kept_map_bytes: usize,
    /// Devices whose path to the coordinator the passive network map
    /// keeps (`network/paths`; about 40 B each, RAM only): the least
    /// recently heard goes first.
    pub passive_paths: usize,
    /// Devices whose link health the hub keeps (`network/health`,
    /// `docs/network-health.md`; RAM only): the least recently heard goes
    /// first.
    pub health_devices: usize,
    /// Hours of link history each of them keeps (16 B an hour; also the
    /// window the weak-link reasons are judged over): hourly
    /// LQI/RSSI minimum, average and maximum, route changes, rejoins and
    /// delivery failures; also the NCP counter samples and energy scans
    /// the health page keeps.
    pub health_hours: usize,
    /// Devices the hub holds at most (`None`: no limit). Without PSRAM
    /// every device lives in internal RAM (`docs/no-psram.md`, measured
    /// per device).
    pub max_devices: Option<usize>,
    /// Group, scene and binding requests sent to devices and not answered
    /// yet, at most (`None`: all at once); the others wait. Each takes about
    /// 250 B until it is answered or given up: 100 members added together
    /// took 25 KB.
    pub group_requests: Option<usize>,
    /// Heap the groups, their members, scenes and bindings may take together
    /// (`None`: no limit). A group takes about 0.35 KB, each of its members
    /// 52 B, a scene 90 B a member, a binding 16 B (32-bit). More of them
    /// are refused; those stored are loaded.
    pub groups_bytes: Option<usize>,
    /// Frames kept per device for `devices/diagnostics`.
    pub diag_frames: usize,
    /// Bytes of the recent log lines kept for `hub/logs` (internal heap
    /// without PSRAM, taken with the first line; the ESP images pick the
    /// profile's at build time, `zrh_espapp::logs::LOGS`).
    pub log_ring_bytes: usize,
    /// Bytes all devices' kept frames take together at most (`None`: no
    /// budget): beyond it the device holding the most frames loses its
    /// oldest (`HubConfig::diag_frames_bytes`). Without PSRAM a fixed
    /// amount instead of `diag_frames` per device.
    pub diag_frames_bytes: Option<usize>,
    /// Devices whose interview knowledge (fingerprint, descriptors,
    /// attribute values, configure results) the engine keeps in RAM once
    /// their stored record holds it, the most recently used (`None`:
    /// every device's, no record read back). The others' is read from
    /// their record when needed (`hub_devices::know`,
    /// `docs/no-psram.md`; in the images built with hub-app's `cold-data`,
    /// those without PSRAM).
    pub cold_cache: Option<usize>,
    /// Stack of the application thread (gateway firmware).
    pub app_stack: usize,
    /// Stack of a maintenance job's thread (network map, backup), while it
    /// runs (gateway firmware).
    pub admin_stack: usize,
    /// A long-lived thread for maintenance jobs, started with the app
    /// (its stack taken while the heap is in one piece); without it each
    /// job gets a thread of its own while it runs, or is refused when its
    /// stack cannot be had.
    pub job_worker: bool,
    /// Stack of the ZRHP host core's driver thread (`None`: the core's
    /// default, 32 KiB, for hosts that do not count; the ESP32 images, PSRAM
    /// or not, give their threads stacks of internal RAM, ESP-IDF's pthread
    /// default, sized to `tools/zrhp-stacks.sh`'s gate).
    pub zrhp_driver_stack: Option<usize>,
    /// Stack of the ZRHP host core's lifecycle thread, which also runs the
    /// coordinator's pump (`None`: the core's default, 12 KiB; see
    /// `zrhp_driver_stack`).
    pub zrhp_lifecycle_stack: Option<usize>,
    /// Internal heap the MQTT bridge needs free to start (with
    /// [`heap_guard`](Self::heap_guard)).
    pub mqtt_min_free: usize,
    /// Joining opens only with this much internal heap free (`None`:
    /// always): the margin the hub keeps plus one more device.
    pub join_min_free: Option<usize>,
    /// Internal heap left to the hub when it queues a frame for a WebSocket
    /// client that has not taken the ones before: with less the client is
    /// closed, as one over its budget ([`ws_may_wait`]). `None`: the
    /// budgets alone.
    pub ws_min_free: Option<usize>,
    /// Internal heap free for clients to be told more of what was loaded
    /// together (an import, an adoption): with less the hub waits for the
    /// network to take what it has, some seconds at most. Nor is anything
    /// queued behind what a client has not taken, a snapshot begun, or a
    /// device that shows new attributes resolved again. `None`: always, and
    /// at once, several clients' snapshots together.
    pub load_min_free: Option<usize>,
    /// Images without PSRAM, on a board with Ethernet: the internal heap
    /// the Wi-Fi station needs free to start while Ethernet has no
    /// address (the station connected, a client connecting and the
    /// margin; it depends on the image's Wi-Fi sdkconfig). `None`: Ethernet
    /// only, the station never starts while the Ethernet driver runs.
    /// Unused with PSRAM (the station is the fallback, kept up).
    pub wifi_fallback_min_free: Option<usize>,
}

impl Resources {
    /// With PSRAM (any size).
    pub const PSRAM: Resources = Resources {
        psram_bytes: 0,
        http_sockets: 7,
        http_stack: 8 * 1024,
        http_lru_purge: true,
        ws_client_bytes: 128 * 1024,
        ws_total_bytes: 384 * 1024,
        snapshot_chunk_bytes: 8 * 1024,
        // A client's pipelined requests (four OTA streams' 4 KiB blocks
        // as base64) and a few clients' frames at once.
        ws_in_client_bytes: 64 * 1024,
        ws_in_total_bytes: 160 * 1024,
        builtin_catalog: true,
        mqtt_queue_bytes: 64 * 1024,
        mqtt_devices_bytes: 256 * 1024,
        heap_guard: false,
        ota_streams: 4,
        kept_map_bytes: 96 * 1024,
        passive_paths: 256,
        health_devices: 256,
        health_hours: 24,
        max_devices: None,
        group_requests: None,
        groups_bytes: None,
        diag_frames: 50,
        diag_frames_bytes: None,
        log_ring_bytes: 3 * 1024,
        cold_cache: None,
        // The deepest path tools/check-gateway-stacks.sh and
        // tools/check-hub-stacks.sh find takes 23.8 KB (zrh-mp10, zrh-pr2,
        // tbr-hub, zrh-donglem), besides the 4 KiB kept for calls through
        // trait objects. An image without that check keeps its own size
        // (firmware/s31hub: RISC-V).
        app_stack: 32 * 1024,
        admin_stack: 12 * 1024,
        job_worker: true,
        // Internal RAM (pthread stacks) as without PSRAM: the deepest paths
        // 5.1 / 3.8 KB (zrh-donglem, zrh-pr2, the Thread BR hub; the
        // lifecycle with the pump), with tools/zrhp-stacks.sh's reserves
        // (1 / 3 KiB). Were 32 / 12 KiB, the core's defaults.
        zrhp_driver_stack: Some(7 * 1024),
        zrhp_lifecycle_stack: Some(7 * 1024),
        mqtt_min_free: 64 * 1024,
        join_min_free: None,
        ws_min_free: None,
        load_min_free: None,
        wifi_fallback_min_free: None,
    };

    /// The no-PSRAM profile: everything in the classic ESP32's ~290 KiB of
    /// internal heap, with Wi-Fi or Ethernet, lwIP and the drivers
    /// (`docs/no-psram.md` has the measurements behind each value).
    pub const NO_PSRAM: Resources = Resources {
        psram_bytes: 0,
        // One browser, one integration and a short HTTP request.
        http_sockets: 3,
        http_stack: 8 * 1024,
        http_lru_purge: false,
        ws_client_bytes: 16 * 1024,
        ws_total_bytes: 32 * 1024,
        snapshot_chunk_bytes: 4 * 1024,
        // One largest frame and small requests per client, two largest
        // frames in all (uploads go in 4 KiB chunks, one at a time).
        ws_in_client_bytes: 20 * 1024,
        ws_in_total_bytes: 36 * 1024,
        builtin_catalog: false,
        mqtt_queue_bytes: 12 * 1024,
        mqtt_devices_bytes: 16 * 1024,
        heap_guard: true,
        ota_streams: 1,
        // The map goes only to the session that asked for it.
        kept_map_bytes: 0,
        // Every device it may hold and some it has not met (a removed
        // device, another network's).
        passive_paths: NO_PSRAM_MAX_DEVICES + 8,
        // As many, with a quarter of the day: about 150 B each.
        health_devices: NO_PSRAM_MAX_DEVICES + 8,
        health_hours: 6,
        max_devices: Some(NO_PSRAM_MAX_DEVICES),
        group_requests: Some(8),
        // Six rooms of four lamps, a group of all, two scenes in each and
        // four remotes take 6.5 KB. Measured on the classic ESP32 on Wi-Fi
        // with 24 devices and 11.6 KB of a test bridge (as if there were
        // 31): with all of it used 31 KB are free, and two clients that
        // ask for every list without a pause leave 8 to 11 KB of them at
        // the least; one such run of five ran out.
        groups_bytes: Some(8 * 1024),
        diag_frames: 8,
        // Every device's 8 frames up to about 15 devices (frames of
        // ~26 B), fewer each beyond.
        diag_frames_bytes: Some(3 * 1024),
        log_ring_bytes: 2 * 1024,
        // Devices being interviewed or configured, a rejoining one.
        cold_cache: Some(NO_PSRAM_COLD_CACHE),
        // The deepest path tools/check-gateway-stacks.sh finds, with the
        // recursions' stated depths (tools/stack-recursion.txt), takes
        // 22.5 KB (zrh-gw90) besides the 4 KiB kept for calls through
        // trait objects. 0.6.0's 28 KiB overflowed into the heap (on the
        // AVATTO GW90-TI: a device resolved again after a catalog commit,
        // 33 KB deep); that path takes 20.7 KB at most since its fix and
        // is in the check (docs/no-psram.md).
        app_stack: 28 * 1024,
        admin_stack: 12 * 1024,
        job_worker: true,
        // The deepest paths tools/check-gateway-stacks.sh finds on
        // zrh-slzb06 (tools/zrhp-stacks.sh), with the reserves it keeps:
        // ZRHP driver 5.4 + 1 KiB (high water measured: 4.4 KB),
        // lifecycle 4.2 + 2 KiB, pump 3.9 + 3 KiB (the core's defaults:
        // 32, 12 and 8 KiB).
        zrhp_driver_stack: Some(7 * 1024),
        zrhp_lifecycle_stack: Some(7 * 1024),
        mqtt_min_free: 48 * 1024,
        // A 40 KiB margin plus a device (~14 KB on the ESP32, measured).
        join_min_free: Some(56 * 1024),
        // One device's definition resolved, or a large reply made.
        ws_min_free: Some(20 * 1024),
        // What the network stack takes of a connection that stalls (~12 KB,
        // measured after the queues were full), above the line before; a
        // device of ten entities resolved takes 20 KB.
        load_min_free: Some(32 * 1024),
        // The full Wi-Fi sdkconfig's station (54 KiB, measured) does not
        // fit next to the Ethernet driver: Ethernet only.
        wifi_fallback_min_free: None,
    };

    /// The lite edition (`docs/lite-edition.md`): the no-PSRAM profile
    /// with Ethernet or Wi-Fi (never both: the station is de-initialised
    /// while Ethernet is up), the ZRHP host core and no MQTT; smaller
    /// stacks, client budgets and diagnostics (frames, log ring, 3 h of
    /// link history), maintenance jobs on threads of their
    /// own, a 24 KiB margin at peak. The device limit and the joining
    /// guard come from the proxy measurements in that document.
    pub const LITE: Resources = Resources {
        // High water 2.3 KB after page loads and sessions (proxy).
        http_stack: 5 * 1024,
        // One browser tab and Home Assistant: queued frames beyond these
        // close the client (a single frame to an idle client always goes).
        ws_client_bytes: 12 * 1024,
        ws_total_bytes: 24 * 1024,
        snapshot_chunk_bytes: 3 * 1024,
        // One largest frame in all, with small requests next to it.
        ws_in_client_bytes: 20 * 1024,
        ws_in_total_bytes: 24 * 1024,
        mqtt_queue_bytes: 0,
        mqtt_devices_bytes: 0,
        max_devices: Some(LITE_MAX_DEVICES),
        // Its devices and some it has not met (a refused one, another
        // network's).
        passive_paths: LITE_MAX_DEVICES + 8,
        health_devices: LITE_MAX_DEVICES + 8,
        // The ZRHP host core leaves less than the other images: at 25
        // devices, with the no-PSRAM profile's 8 KiB of them, two clients
        // that ask for every list without a pause used up the rest.
        groups_bytes: Some(5 * 1024),
        // Half the no-PSRAM profile's 6 h: 0.10 KB a device instead of
        // 0.15 (the weak-link reasons are judged over these hours).
        health_hours: 3,
        cold_cache: Some(LITE_COLD_CACHE),
        // Every device's 8 frames up to about 5 devices, fewer each
        // beyond (2 at 20).
        diag_frames_bytes: Some(1024),
        // About a dozen recent lines (`hub/logs`).
        log_ring_bytes: 1024,
        job_worker: false,
        // The deepest paths tools/check-gateway-stacks.sh finds on
        // zrh-lite (tools/zrhp-stacks.sh), with the reserves it keeps:
        // ZRHP driver 5.3 + 1 KiB, lifecycle 4.1 + 2 KiB, pump 3.8 +
        // 3 KiB (high water measured on the lite proxy: 4.7, 3.3 and
        // 3.6 KB, docs/lite-edition.md). The application thread's stack
        // is the no-PSRAM profile's.
        zrhp_driver_stack: Some(7 * 1024),
        zrhp_lifecycle_stack: Some(7 * 1024),
        // A 24 KiB margin at peak, a client connecting (20 KB) and one more
        // device (~2.6 KB), measured on the proxy.
        join_min_free: Some(48 * 1024),
        // The lite sdkconfig's station (24.6 KB connected, measured: no
        // WPA3 or Enterprise), a client connecting (20 KB), the 24 KiB
        // margin.
        wifi_fallback_min_free: Some(68 * 1024),
        ..Self::NO_PSRAM
    };

    /// The lite edition's ZNP image (`zrh-lite-znp`): [`Self::LITE`] with
    /// more devices. Without the ZRHP host core (its four threads and its
    /// state) the proxy had ~40 KB more internal heap free at every point
    /// (docs/lite-edition.md, "Device caps"); the joining guard is the
    /// same. Its passive map and link history follow its device limit.
    pub const LITE_ZNP: Resources = Resources {
        max_devices: Some(LITE_ZNP_MAX_DEVICES),
        passive_paths: LITE_ZNP_MAX_DEVICES + 8,
        health_devices: LITE_ZNP_MAX_DEVICES + 8,
        groups_bytes: Self::NO_PSRAM.groups_bytes,
        ..Self::LITE
    };

    /// The lite edition's EZSP image (`zrh-gw03`, an EFR32MG21 with
    /// EmberZNet): [`Self::LITE`] with the ZNP image's device limit. The
    /// EZSP backend's heap is the ZNP backend's within 0.7 KB at the start
    /// and the same per device (`crates/hub-app/tests/backend_heap.rs`,
    /// `HUB_HEAP_BACKENDS=ezsp`), its worker 1 KiB larger
    /// (docs/lite-edition.md, "Device caps").
    pub const LITE_EZSP: Resources = Resources {
        max_devices: Some(LITE_EZSP_MAX_DEVICES),
        passive_paths: LITE_EZSP_MAX_DEVICES + 8,
        health_devices: LITE_EZSP_MAX_DEVICES + 8,
        groups_bytes: Self::NO_PSRAM.groups_bytes,
        ..Self::LITE
    };

    /// The Linux daemon and `hubctl serve` (`hub_host::server`,
    /// `hub_app::AppConfig::default`): the PSRAM profile with the
    /// WebSocket budgets of a general-purpose OS. Requests up to
    /// [`HOST_MAX_MESSAGE`]; snapshots go in 64 KiB pieces; a single reply
    /// of a large install (200 catalog devices: `entities/list` 1.3 MB)
    /// fits next to frames already queued. The other fields are the
    /// PSRAM profile's (the HTTP server has its own `ServerOptions`).
    pub const HOST: Resources = Resources {
        ws_client_bytes: 16 * 1024 * 1024,
        ws_total_bytes: 64 * 1024 * 1024,
        snapshot_chunk_bytes: 64 * 1024,
        ws_in_client_bytes: 256 * 1024,
        ws_in_total_bytes: 4 * 1024 * 1024,
        ..Self::PSRAM
    };

    /// The limits for `psram_bytes` of PSRAM (0: [`Self::NO_PSRAM`]).
    pub const fn for_psram(psram_bytes: usize) -> Self {
        let base = if psram_bytes == 0 { Self::NO_PSRAM } else { Self::PSRAM };
        Self { psram_bytes, ..base }
    }

    /// The no-PSRAM profile.
    pub const fn no_psram() -> Self {
        Self::NO_PSRAM
    }

    /// The largest `network/paths` reply (the passive network map leaves
    /// out the devices heard longest ago beyond it): three quarters of
    /// [`ws_client_bytes`](Self::ws_client_bytes), the rest for frames
    /// already queued to the client, as with
    /// [`kept_map_bytes`](Self::kept_map_bytes).
    pub const fn paths_reply_bytes(self) -> usize {
        self.ws_client_bytes / 4 * 3
    }

    /// The largest `network/health` reply: the same three quarters of
    /// [`ws_client_bytes`](Self::ws_client_bytes) (the devices beyond it go
    /// to the next page).
    pub const fn health_reply_bytes(self) -> usize {
        self.paths_reply_bytes()
    }

    pub const fn internal_fallback(self) -> bool {
        self.psram_bytes == 0
    }

    /// `hub/system` `memory_mode`: `psram` or `no-psram`.
    pub const fn memory_mode(self) -> &'static str {
        if self.internal_fallback() { "no-psram" } else { "psram" }
    }
}

/// The largest WebSocket frame the ESP hubs read: a longer one closes the
/// client (1009) unread.
pub const WS_MAX_FRAME: usize = 16 * 1024;

/// The largest WebSocket message the Linux daemon reads (its
/// `ServerOptions::max_message`).
pub const HOST_MAX_MESSAGE: usize = 64 * 1024;

/// Bytes a request frame waiting for the application costs besides its
/// text (the input, its channel slot), in
/// [`Resources::ws_in_client_bytes`].
pub const WS_IN_OVERHEAD: usize = 64;

/// Bytes queued to a WebSocket client, or to all of them, not sent yet
/// ([`ws_admit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WsQueue {
    /// All of them.
    pub queued: usize,
    /// Of those, the messages queued as [`WsAdmit::Oversize`].
    pub over: usize,
}

/// How a frame is queued to a WebSocket client ([`ws_admit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsAdmit {
    /// Over the budgets: the client is closed.
    Refused,
    /// Within them.
    Queued,
    /// A message longer than the client's budget, counted apart
    /// ([`WsQueue::over`]) until it is sent.
    Oversize,
}

/// Whether a frame that costs `cost` bytes (its allocation's capacity and
/// the queue's overhead) may be queued to a WebSocket client (`client`,
/// before it) while all clients have `all` queued, within the budgets of
/// one client (`client_max`, [`Resources::ws_client_bytes`]) and of all
/// (`total_max`, [`Resources::ws_total_bytes`]).
///
/// A message longer than a client's budget (a large reply) goes to a
/// client with nothing queued, one such message at a time on the whole hub
/// unless they all fit the total; it is counted apart while it is queued.
/// Any other frame goes to a client that has none of its other frames
/// queued (it is not behind, whatever the others are), or that stays within
/// its budget and the total, both without the long messages. So a client
/// is closed only when it falls behind itself or the clients' queues are
/// full, never because a long message to another client (or to itself) is
/// on its way; all clients together hold at most the total, one long
/// message and one frame per client that has nothing else queued.
pub const fn ws_admit(client: WsQueue, all: WsQueue, cost: usize, client_max: usize, total_max: usize) -> WsAdmit {
    if cost > client_max {
        let one = all.over == 0 || all.queued.saturating_add(cost) <= total_max;
        return if client.queued == 0 && one { WsAdmit::Oversize } else { WsAdmit::Refused };
    }
    let mine = client.queued.saturating_sub(client.over);
    let others = all.queued.saturating_sub(all.over);
    if mine == 0 || (mine.saturating_add(cost) <= client_max && others.saturating_add(cost) <= total_max) {
        WsAdmit::Queued
    } else {
        WsAdmit::Refused
    }
}

/// Whether another frame may wait behind those a WebSocket client (`client`)
/// has not taken, with `free` bytes of internal heap: not below `min_free`
/// ([`Resources::ws_min_free`]). The budgets of [`ws_admit`] and what the
/// network stack holds of a stalled connection together exceed what a hub
/// without PSRAM has left with many devices.
pub const fn ws_may_wait(client: WsQueue, free: usize, min_free: Option<usize>) -> bool {
    match min_free {
        Some(min) => client.queued == 0 || free >= min,
        None => true,
    }
}

/// Devices of the no-PSRAM profile (see [`Resources::max_devices`]): the
/// RAM its first 16 devices took (~4.05 KB each with their link history, 8
/// diagnostics frames included) at ~2.57 KB per catalog device with its
/// link history, the frames a fixed 3 KiB (docs/no-psram.md). The joining
/// guard (`join_min_free`) still stops where the heap ends.
pub const NO_PSRAM_MAX_DEVICES: usize = 24;

/// Devices whose interview knowledge stays in RAM without PSRAM (see
/// [`Resources::cold_cache`]; ~0.7 KB each on the ESP32).
pub const NO_PSRAM_COLD_CACHE: usize = 4;

/// [`NO_PSRAM_COLD_CACHE`] of the lite edition.
pub const LITE_COLD_CACHE: usize = 2;

/// Devices of the lite edition on Ethernet (see [`Resources::max_devices`];
/// on Wi-Fi the joining guard stops earlier, at about 16, estimated): what the
/// measured heap holds of catalog devices at ~2.57 KB each with their
/// link history (generic devices: ~2.14 KB, 24), the devices' interview
/// knowledge read from their records, plus the 7.66 KB the ZRHP host core no longer
/// takes (the minimal host's link, a boxed call in the driver's channel)
/// and, measured on the ESP32 since, the 5 KiB the gateway's UART read by
/// the driver left free (no reader thread), the 3.18 KB of the link's
/// payload arenas (`tests/backend_heap.rs`) and the 7.0 KB the pump on
/// the lifecycle's thread left free (no `zrhp-pump` thread;
/// docs/lite-edition.md, "Device caps"). That leaves room for 27; not
/// raised until measured.
pub const LITE_MAX_DEVICES: usize = 25;

/// Devices of the lite edition's ZNP image on Ethernet (see
/// [`Resources::max_devices`]; on Wi-Fi the joining guard stops at about
/// 26): the ZRHP image's budget in 0.6.0 plus the ~40 KB the ZNP backend
/// left free then, at ~2.57 KB per catalog device (generic: 40). The ZNP
/// worker's 9 KiB less than when measured leave room for 37; not raised
/// until measured
/// (docs/lite-edition.md, "Device caps").
pub const LITE_ZNP_MAX_DEVICES: usize = 33;

/// Devices of the lite edition's EZSP image on Ethernet (see
/// [`Resources::max_devices`]; on Wi-Fi the joining guard stops at about
/// 25): the ZNP image's room at peak (~100 KB on Ethernet, ~78 KB on Wi-Fi)
/// less the EZSP worker's 1 KiB more stack (12 KiB against 11) and the
/// 0.7 KB more heap the EZSP backend took on the host, at ~2.57 KB per
/// catalog device: 36 on Ethernet (generic: 43), 27 on Wi-Fi. Held at the
/// ZNP image's 33 until measured on a unit (docs/lite-edition.md, "Device
/// caps").
pub const LITE_EZSP_MAX_DEVICES: usize = 33;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_psram_selects_the_no_psram_profile() {
        let fallback = Resources::for_psram(0);
        let normal = Resources::for_psram(2 * 1024 * 1024);
        assert_eq!(fallback, Resources::no_psram());
        assert!(fallback.internal_fallback());
        assert_eq!(fallback.memory_mode(), "no-psram");
        assert!(!fallback.builtin_catalog);
        assert!(!fallback.http_lru_purge && normal.http_lru_purge);
        assert!(fallback.heap_guard && !normal.heap_guard);
        assert!(fallback.http_sockets >= 3 && fallback.http_sockets < normal.http_sockets);
        assert!(fallback.ws_client_bytes < normal.ws_client_bytes);
        assert!(fallback.mqtt_queue_bytes < normal.mqtt_queue_bytes);
        assert!(fallback.ota_streams >= 1 && fallback.ota_streams < normal.ota_streams);
        assert!(fallback.kept_map_bytes < normal.kept_map_bytes);
        // Internal RAM bounds what the hub holds; PSRAM does not.
        assert_eq!(fallback.max_devices, Some(NO_PSRAM_MAX_DEVICES));
        assert_eq!(normal.max_devices, None);
        // Devices' interview knowledge: from their records without PSRAM,
        // all in RAM with it (no record read back).
        assert_eq!((fallback.cold_cache, normal.cold_cache), (Some(NO_PSRAM_COLD_CACHE), None));
        // Frames: a fixed budget without PSRAM, per device with it.
        assert!(fallback.diag_frames_bytes.is_some() && normal.diag_frames_bytes.is_none());
        assert!(fallback.diag_frames < normal.diag_frames);
        assert!(fallback.app_stack < normal.app_stack);
        // Thread stacks are internal RAM either way.
        assert_eq!(
            (fallback.zrhp_driver_stack, fallback.zrhp_lifecycle_stack),
            (normal.zrhp_driver_stack, normal.zrhp_lifecycle_stack)
        );
        assert!(fallback.join_min_free.is_some() && normal.join_min_free.is_none());
    }

    #[test]
    fn the_psram_profile_keeps_the_limits_it_always_had() {
        let r = Resources::for_psram(2 * 1024 * 1024);
        assert_eq!(
            (r.http_sockets, r.ws_client_bytes, r.ws_total_bytes, r.snapshot_chunk_bytes, r.ota_streams, r.kept_map_bytes),
            (7, 128 * 1024, 384 * 1024, 8 * 1024, 4, 96 * 1024)
        );
        assert_eq!((r.mqtt_queue_bytes, r.mqtt_devices_bytes, r.diag_frames), (64 * 1024, 256 * 1024, 50));
        assert_eq!((r.app_stack, r.admin_stack, r.mqtt_min_free), (32 * 1024, 12 * 1024, 64 * 1024));
    }

    /// Low memory closes a client that is behind, never one that is not.
    #[test]
    fn frames_do_not_wait_for_a_client_when_memory_is_low() {
        let min = Resources::NO_PSRAM.ws_min_free;
        let behind = WsQueue { queued: 300, over: 0 };
        let low = min.unwrap() - 1;
        assert!(!ws_may_wait(behind, low, min) && ws_may_wait(behind, low + 1, min));
        assert!(ws_may_wait(WsQueue::default(), 0, min));
        assert!(ws_may_wait(behind, 0, Resources::PSRAM.ws_min_free));
    }

    #[test]
    fn every_psram_size_gets_the_same_limits() {
        // 2 MB Quad (N4R2/N8R2), 8 MB Octal (N4R8/N8R8), 16 MB.
        let two = Resources::for_psram(2 * 1024 * 1024);
        for mb in [4, 8, 16] {
            let r = Resources::for_psram(mb * 1024 * 1024);
            assert_eq!(r.memory_mode(), "psram");
            assert_eq!(Resources { psram_bytes: two.psram_bytes, ..r }, two);
        }
    }

    #[test]
    fn the_lite_edition_is_the_no_psram_profile_trimmed() {
        let (lite, base) = (Resources::LITE, Resources::NO_PSRAM);
        assert!(lite.internal_fallback() && lite.heap_guard && !lite.builtin_catalog);
        assert_eq!((lite.http_sockets, lite.http_lru_purge, lite.ota_streams, lite.kept_map_bytes), (3, false, 1, 0));
        assert!(lite.http_stack < base.http_stack && lite.app_stack == base.app_stack);
        assert!(lite.ws_client_bytes < base.ws_client_bytes && lite.ws_total_bytes < base.ws_total_bytes);
        assert!(lite.zrhp_driver_stack <= base.zrhp_driver_stack);
        assert!(lite.zrhp_lifecycle_stack.is_some());
        assert!(lite.zrhp_lifecycle_stack <= base.zrhp_lifecycle_stack);
        assert!(!lite.job_worker && base.job_worker && Resources::PSRAM.job_worker);
        assert_eq!(lite.max_devices, Some(LITE_MAX_DEVICES));
        assert!(lite.cold_cache < base.cold_cache && lite.cold_cache.is_some());
        assert!(lite.join_min_free < base.join_min_free);
        // Diagnostics near the RAM cap: half the frames' budget and log ring.
        assert!(lite.diag_frames_bytes < base.diag_frames_bytes && lite.log_ring_bytes < base.log_ring_bytes);
        // The SLZB-06's full Wi-Fi stays Ethernet-only; the lite station is
        // the measured fallback.
        assert_eq!((base.wifi_fallback_min_free, lite.wifi_fallback_min_free), (None, Some(68 * 1024)));
        // The ZNP image: only the device limit, the tables that follow it
        // and the room for groups differ.
        let znp = Resources::LITE_ZNP;
        let same = Resources {
            max_devices: lite.max_devices,
            passive_paths: lite.passive_paths,
            health_devices: lite.health_devices,
            groups_bytes: lite.groups_bytes,
            ..znp
        };
        assert_eq!(same, lite);
        assert!(znp.groups_bytes > lite.groups_bytes);
        assert!(znp.max_devices > lite.max_devices);
        // The EZSP image: the same, with its own device limit.
        let ezsp = Resources::LITE_EZSP;
        let same = Resources {
            max_devices: lite.max_devices,
            passive_paths: lite.passive_paths,
            health_devices: lite.health_devices,
            groups_bytes: lite.groups_bytes,
            ..ezsp
        };
        assert_eq!(same, lite);
        assert!(ezsp.groups_bytes > lite.groups_bytes);
        assert!(ezsp.max_devices > lite.max_devices && ezsp.max_devices <= znp.max_devices);
    }

    #[test]
    fn every_client_may_send_its_largest_frame() {
        let esp = [Resources::NO_PSRAM, Resources::PSRAM, Resources::LITE, Resources::LITE_ZNP, Resources::LITE_EZSP].map(|r| (r, WS_MAX_FRAME));
        for (r, frame) in esp.into_iter().chain([(Resources::HOST, HOST_MAX_MESSAGE)]) {
            assert!(r.ws_in_client_bytes >= frame + WS_IN_OVERHEAD, "{r:?}");
            assert!(r.ws_in_total_bytes >= r.ws_in_client_bytes, "{r:?}");
        }
        // Without PSRAM two clients' largest frames, with it more.
        assert!(Resources::NO_PSRAM.ws_in_total_bytes >= 2 * (WS_MAX_FRAME + WS_IN_OVERHEAD));
        assert!(Resources::PSRAM.ws_in_total_bytes > Resources::NO_PSRAM.ws_in_total_bytes);
        assert!(Resources::LITE.ws_in_total_bytes <= Resources::NO_PSRAM.ws_in_total_bytes);
    }

    #[test]
    fn the_host_profile_differs_in_its_websocket_budgets_only() {
        let h = Resources::HOST;
        let same = Resources {
            ws_client_bytes: h.ws_client_bytes,
            ws_total_bytes: h.ws_total_bytes,
            snapshot_chunk_bytes: h.snapshot_chunk_bytes,
            ws_in_client_bytes: h.ws_in_client_bytes,
            ws_in_total_bytes: h.ws_in_total_bytes,
            ..Resources::PSRAM
        };
        assert_eq!(same, h);
        assert!(h.ws_client_bytes > Resources::PSRAM.ws_client_bytes);
    }

    #[test]
    fn snapshot_pieces_leave_room_in_the_client_budget() {
        for r in [Resources::for_psram(0), Resources::for_psram(1), Resources::LITE, Resources::HOST] {
            assert!(2 * r.snapshot_chunk_bytes <= r.ws_client_bytes / 2);
            assert!(r.ws_client_bytes <= r.ws_total_bytes);
            assert!(r.kept_map_bytes < r.ws_client_bytes);
            assert!(r.paths_reply_bytes() < r.ws_client_bytes);
            assert!(r.health_reply_bytes() < r.ws_client_bytes);
        }
    }

    #[test]
    fn idle_clients_take_one_message_past_the_budgets_at_a_time() {
        use WsAdmit::*;
        let (client, all) = (16 * 1024, 32 * 1024);
        let q = |queued, over| WsQueue { queued, over };
        let admit = |c, a, cost| ws_admit(c, a, cost, client, all);
        // A client with frames queued stays within both budgets.
        assert_eq!(admit(q(1, 0), q(1, 0), client - 1), Queued);
        assert_eq!(admit(q(1, 0), q(1, 0), client), Refused);
        assert_eq!(admit(q(1, 0), q(all - 2048, 0), 4096), Refused);
        // An idle client's reply longer than its budget goes...
        assert_eq!(admit(q(0, 0), q(0, 0), 100 * 1024), Oversize);
        assert_eq!(admit(q(0, 0), q(all - 1024, 0), 100 * 1024), Oversize);
        // ...one at a time: not while another one is queued...
        assert_eq!(admit(q(0, 0), q(100 * 1024, 100 * 1024), 20 * 1024), Refused);
        // ...nor to a client with frames queued.
        assert_eq!(admit(q(64, 0), q(64, 0), 20 * 1024), Refused);
        let mut total = q(0, 0);
        for _ in 0..8 {
            if admit(q(0, 0), total, 100 * 1024) == Oversize {
                total = q(total.queued + 100 * 1024, total.over + 100 * 1024);
            }
        }
        assert_eq!(total.queued, 100 * 1024);
    }

    /// A map scan on a lite hub: a long `job_result` to the web page is on
    /// its way while Home Assistant gets its events (`job_done`, states).
    /// Neither is closed for it, as long as each keeps up itself.
    #[test]
    fn a_long_message_on_its_way_closes_no_other_client() {
        use WsAdmit::*;
        let lite = Resources::LITE;
        let (client, all) = (lite.ws_client_bytes, lite.ws_total_bytes);
        let admit = |c, a, cost| ws_admit(c, a, cost, client, all);
        let map = 77 * 1024;
        let mut ui = WsQueue::default();
        let mut ha = WsQueue::default();
        let total = |ui: WsQueue, ha: WsQueue| WsQueue { queued: ui.queued + ha.queued, over: ui.over + ha.over };
        assert_eq!(admit(ui, total(ui, ha), map), Oversize);
        ui = WsQueue { queued: map, over: map };
        // The page's own `job_done` behind its map.
        assert_eq!(admit(ui, total(ui, ha), 300), Queued);
        ui.queued += 300;
        // Home Assistant: `job_done` and a burst of states, nothing sent yet.
        for _ in 0..20 {
            assert_eq!(admit(ha, total(ui, ha), 400), Queued);
            ha.queued += 400;
        }
        // A client that does fall behind is still closed.
        while admit(ha, total(ui, ha), 400) == Queued {
            ha.queued += 400;
        }
        assert!(ha.queued + 400 > client);
    }

    #[test]
    fn link_history_is_a_day_with_psram_and_a_quarter_without() {
        let (p, n) = (Resources::for_psram(1), Resources::NO_PSRAM);
        assert_eq!((p.health_devices, p.health_hours), (256, 24));
        assert_eq!((n.health_devices, n.health_hours), (NO_PSRAM_MAX_DEVICES + 8, 6));
        // Every profile with a device limit: its devices and 8 more.
        for (r, hours) in [(n, 6), (Resources::LITE, 3), (Resources::LITE_ZNP, 3), (Resources::LITE_EZSP, 3)] {
            let max = r.max_devices.unwrap();
            assert_eq!((r.health_devices, r.health_hours, r.passive_paths), (max + 8, hours, max + 8));
        }
    }
}
