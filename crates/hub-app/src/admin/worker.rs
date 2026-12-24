//! The job threads: jobs registered and started on their lane, answered
//! at once or in the background with progress events.

use super::*;

/// Heap a job needs besides its stack (its result, frames in flight).
const JOB_HEAP_RESERVE: usize = 16 * 1024;

impl Admin {
    /// Run `f` on the job thread; `busy` while another job runs.
    pub(super) fn spawn(
        &mut self,
        name: &'static str,
        out: Out,
        sid: SessionId,
        id: u64,
        f: impl FnOnce(&Out) -> Result<Reply, ApiError> + Send + 'static,
    ) -> Vec<String> {
        // One thread entry for every job (no per-closure copy of it).
        self.spawn_job(name, out, sid, id, Box::new(f))
    }

    fn spawn_job(&mut self, name: &'static str, out: Out, sid: SessionId, id: u64, f: Job) -> Vec<String> {
        let body: jobs::BgBody = Box::new(move |bg| {
            f(bg.out()).map(|r| match r {
                Reply::Json(v) => frame(id, Ok(v)),
                Reply::Frame(t) => t,
            })
        });
        self.launch(name, false, 1, Duration::from_secs(1), out, sid, id, body)
    }

    /// Reads the Sink Table of the NCP `ieee` (zigbee-rs), after writing the
    /// pairings of another radio into it: [`JobOut::GpTable`]. `false`: not
    /// started, try again.
    #[cfg(feature = "host-gp")]
    pub(crate) fn gp_table(&mut self, out: Out, net: Arc<dyn NetworkAdmin>, records: Arc<dyn crate::Records>, ieee: u64) -> bool {
        let refused = self.spawn("gp table", out, 0, 0, move |out| {
            let over = kv::with(&*records, |kv| hub_gp::mirror::to_hand_over(kv, ieee));
            let mut table = net.gp_sink_read();
            if let (Some(over), Ok(have)) = (&over, &table) {
                let missing: Vec<_> = over.iter().filter(|r| !have.iter().any(|h| h.gpd_id == r.gpd_id)).collect();
                for r in &missing {
                    match net.gp_sink_put(r) {
                        Ok(_) => info!("gp: {} goes on with the radio's own sink", r.gpd_id),
                        Err(e) => warn!("gp: the radio does not take {}: {e}", r.gpd_id),
                    }
                }
                if !missing.is_empty() {
                    table = net.gp_sink_read();
                }
            }
            if let Err(e) = &table {
                warn!("gp: the radio's sink table: {e}");
            }
            out(JobOut::GpTable(ieee, table.ok().filter(|_| over.is_some())));
            Ok(Reply::Json(J::Null))
        });
        refused.is_empty()
    }

    /// A background job on the heavy lane: answered at once with its ID;
    /// progress and the end come as `network` events, the result as a
    /// `job_result` frame to this session (and `network/job/result`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_bg(&mut self, kind: &'static str, passes: u32, estimate: Duration, out: Out, sid: SessionId, id: u64, body: jobs::BgBody) -> Vec<String> {
        self.launch(kind, true, passes, estimate, out, sid, id, body)
    }

    /// Register and start a job: a request/response one (its body returns
    /// the whole result frame) or a background one.
    #[allow(clippy::too_many_arguments)]
    fn launch(&mut self, kind: &'static str, background: bool, passes: u32, estimate: Duration, out: Out, sid: SessionId, id: u64, body: jobs::BgBody) -> Vec<String> {
        // Reads and settings do not wait for a scan.
        let lane = if !background && matches!(kind, "diagnostics" | "TX power" | "install code" | "health" | "gp table") { Lane::Light } else { Lane::Heavy };
        let (job, cancel) = match self.board.lock().unwrap().start(lane, kind, background, passes, estimate) {
            Ok(j) => j,
            Err(e) => return vec![frame(id, Err(e))],
        };
        // A job thread needs its stack in one block plus room for its
        // result and the frames in flight: without it, refuse instead of
        // running the heap dry. Both in byte-accessible internal RAM
        // (`Platform::heap`), where thread stacks are: on the Dongle Max
        // the internal RAM in all also counts IRAM that no stack can use.
        // The worker's stack exists already; only a second job needs its
        // own.
        let own_stack = self.worker.as_ref().is_none_or(jobs::Worker::is_busy);
        let need = if own_stack { self.job_stack } else { 0 };
        if let Some((free, largest)) = self.platform.as_ref().and_then(|p| p.heap())
            && (free < need + JOB_HEAP_RESERVE || largest < need)
        {
            self.board.lock().unwrap().finish(job);
            let e = ApiError::new(
                "busy",
                format!(
                    "low memory ({} KB free, largest block {} KB, of byte-accessible internal RAM): try again when the running job ended",
                    free / 1024,
                    largest / 1024
                ),
            );
            return vec![frame(id, Err(e))];
        }
        let exec = jobs::Exec { worker: self.worker.as_ref(), stack: self.job_stack, platform: self.platform.clone() };
        match jobs::run(self.board.clone(), job, kind, cancel, out, sid, exec, (!background).then_some(id), body) {
            Ok(()) if background => {
                vec![format!("{{\"id\":{id},\"type\":\"result\",\"success\":true,\"result\":{{\"job\":{job},\"kind\":\"{kind}\",\"passes\":{passes}}}}}")]
            }
            Ok(()) => Vec::new(),
            Err(e) => vec![frame(id, Err(e))],
        }
    }

    /// Progress events of the running background jobs (the app sends them
    /// once a second).
    #[inline(never)]
    pub fn progress_events(&self) -> Vec<J> {
        self.board.lock().unwrap().progress_events()
    }

    /// Maintenance jobs running (on their threads).
    pub fn jobs_running(&self) -> usize {
        self.board.lock().unwrap().running()
    }

    /// Whether a job that replaces the network or changes its channel runs:
    /// what devices do meanwhile is not their own doing.
    pub fn network_changing(&self) -> bool {
        let jobs = ["channel change", "restore", "import", "network reset", "form", "network adopt"];
        self.board.lock().unwrap().kinds().any(|k| jobs.contains(&k))
    }

    /// Scan progress from the coordinator: `done` of `total` channels.
    #[inline(never)]
    pub fn scan_progress(&self, done: u8, total: u8) {
        self.board.lock().unwrap().scan_progress(done, total);
    }
}
