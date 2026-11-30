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

fn builder(name: &str, stack: usize) -> Builder {
    let b = Builder::new().name(name.into());
    if stack > 0 { b.stack_size(stack) } else { b }
}

/// `Builder::new().name(name).stack_size(stack).spawn(f)` (`stack` 0: the
/// platform's default), named on the RTOS too.
pub fn spawn<F, T>(name: &str, stack: usize, f: F) -> io::Result<JoinHandle<T>>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let restore = NAMER.get().map(|namer| namer(name));
    let spawned = builder(name, stack).spawn(f);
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
        let h = super::spawn("zrhp-link", 64 * 1024, || {
            std::thread::current().name().map(str::to_string)
        })
        .unwrap();
        assert_eq!(h.join().unwrap().as_deref(), Some("zrhp-link"));
        let named = NAMED.lock().unwrap().clone();
        let at = named.iter().position(|n| n == "zrhp-link").unwrap();
        assert_eq!(named[at + 1], "restored");
        assert_eq!(
            super::spawn("default-stack", 0, || 7)
                .unwrap()
                .join()
                .unwrap(),
            7
        );
    }
}
