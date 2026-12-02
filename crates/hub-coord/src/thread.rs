//! Named threads: [`spawn`] names the thread for std and, through the
//! firmware's [`set_namer`], for the RTOS too (ESP-IDF's pthreads are
//! otherwise all FreeRTOS tasks named `pthread`: in crash records, core
//! dumps and `hub cpu` they could not be told apart).

use std::io;
use std::sync::OnceLock;
use std::thread::{Builder, JoinHandle};

/// Makes `name` the RTOS task name of the threads the calling thread
/// spawns next; the returned function restores the caller's setting.
pub type Namer = fn(name: &str) -> Box<dyn FnOnce()>;

static NAMER: OnceLock<Namer> = OnceLock::new();

/// Installs the firmware's [`Namer`] (the first one stays).
pub fn set_namer(namer: Namer) {
    let _ = NAMER.set(namer);
}

/// `Builder::new().name(name).stack_size(stack).spawn(f)`, named on the
/// RTOS too. A thread with a result sends it back (a channel).
pub fn spawn(
    name: &str,
    stack: usize,
    f: impl FnOnce() + Send + 'static,
) -> io::Result<JoinHandle<()>> {
    spawn_boxed(name, stack, Box::new(f))
}

/// The one body (std's spawn is generic: one instance for all threads).
#[inline(never)]
fn spawn_boxed(
    name: &str,
    stack: usize,
    f: Box<dyn FnOnce() + Send>,
) -> io::Result<JoinHandle<()>> {
    // The fuzz targets (`fuzz/`) run under AddressSanitizer, whose frames
    // outgrow the stacks sized for the firmware.
    #[cfg(fuzzing)]
    let stack = stack.max(1 << 20);
    let restore = NAMER.get().map(|namer| namer(name));
    let spawned = Builder::new().name(name.into()).stack_size(stack).spawn(f);
    if let Some(restore) = restore {
        restore();
    }
    spawned
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    static NAMED: Mutex<Vec<String>> = Mutex::new(Vec::new());

    fn namer(name: &str) -> Box<dyn FnOnce()> {
        NAMED.lock().unwrap().push(name.into());
        Box::new(|| NAMED.lock().unwrap().push("restored".into()))
    }

    #[test]
    fn the_thread_has_its_name_and_the_namer_sees_it() {
        super::set_namer(namer);
        let (tx, rx) = std::sync::mpsc::channel();
        let h = super::spawn("zrhp-link", 64 * 1024, move || {
            tx.send(std::thread::current().name().map(str::to_string))
                .unwrap();
        })
        .unwrap();
        h.join().unwrap();
        assert_eq!(rx.recv().unwrap().as_deref(), Some("zrhp-link"));
        let named = NAMED.lock().unwrap().clone();
        let at = named.iter().position(|n| n == "zrhp-link").unwrap();
        assert_eq!(named[at + 1], "restored");
    }
}
