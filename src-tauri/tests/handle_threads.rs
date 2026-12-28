//! Clones of the app handle are cloned and dropped on many threads at once:
//! every async command returns its answer on a tokio worker and drops its
//! webview there, while the main thread clones it for the next request.
//! None of that may touch reference counts that are not thread safe.
//! On 2026-12-18 tuxhub 0.18.0 died with "double free or corruption" in
//! exactly this place.
//!
//! The test needs a display (Wayland or X11), like the hub itself.

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;

use tauri::{WebviewUrl, WebviewWindowBuilder};

const THREADS: usize = 8;
const ROUNDS: usize = 200_000;
/// Calls waiting for the main thread at once. Windows queues at most 10,000
/// messages for a thread and refuses more, as if the event loop were gone.
const WAITING: usize = 1_000;

fn main() -> ExitCode {
    // A panic on another thread would leave the event loop running forever.
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        report(info);
        std::process::exit(101);
    }));

    let app = tauri::Builder::default()
        .build(tauri::generate_context!())
        .expect("the test app could not be built");
    let handle = app.handle().clone();
    let done = Arc::new(AtomicBool::new(false));

    // The main thread keeps cloning too, as it does for every IPC request.
    let feeder = {
        let handle = handle.clone();
        let done = done.clone();
        let waiting = Arc::new(AtomicUsize::new(0));
        thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                if waiting.load(Ordering::Relaxed) < WAITING {
                    waiting.fetch_add(1, Ordering::Relaxed);
                    let h = handle.clone();
                    let waiting = waiting.clone();
                    handle
                        .run_on_main_thread(move || {
                            for _ in 0..1_000 {
                                drop(h.clone());
                            }
                            waiting.fetch_sub(1, Ordering::Relaxed);
                        })
                        .expect("the main thread takes no calls");
                }
                thread::yield_now();
            }
        })
    };

    let workers: Vec<_> = (0..THREADS)
        .map(|_| {
            let handle = handle.clone();
            thread::spawn(move || {
                for _ in 0..ROUNDS {
                    drop(handle.clone());
                }
            })
        })
        .collect();
    {
        let handle = handle.clone();
        let done = done.clone();
        thread::spawn(move || {
            for w in workers {
                w.join().expect("a worker thread panicked");
            }
            done.store(true, Ordering::Relaxed);
            feeder.join().expect("the feeding thread panicked");
            // Wait until the main thread has run and dropped every queued clone.
            let (tx, rx) = mpsc::channel();
            handle
                .run_on_main_thread(move || tx.send(()).unwrap())
                .expect("the main thread is gone");
            rx.recv().expect("the main thread is gone");
            // A new window registers itself in the shared state the clones
            // counted on; after a lost count that memory is already freed.
            let probe = WebviewWindowBuilder::new(&handle, "probe", WebviewUrl::default())
                .visible(false)
                .build()
                .expect("the probe window could not be built");
            probe
                .destroy()
                .expect("the probe window could not be closed");
            handle.exit(0);
        });
    }
    drop(handle);

    let code = app.run_return(|_, _| {});
    if code == 0 {
        println!("handle_threads: {THREADS} threads x {ROUNDS} clones without damage");
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
