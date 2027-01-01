//! A line on stderr every few seconds while a long comparison runs: what it is doing. Nothing for a short one.

use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(5);

/// Ends when it is dropped.
pub struct Progress {
    to: Option<Sender<String>>,
    thread: Option<JoinHandle<()>>,
}

impl Progress {
    pub fn start(what: &str) -> Progress {
        Progress::every(EVERY, what, |line| eprintln!("{line}"))
    }

    fn every(each: Duration, what: &str, print: impl Fn(String) + Send + 'static) -> Progress {
        let (to, from) = channel::<String>();
        let mut what = what.to_string();
        let thread = std::thread::spawn(move || {
            let start = Instant::now();
            let mut next = start + each;
            loop {
                match from.recv_timeout(next.saturating_duration_since(Instant::now())) {
                    Ok(now) => what = now,
                    Err(RecvTimeoutError::Timeout) => {
                        print(format!("waterline: {what} ({} s)", start.elapsed().as_secs()));
                        next = Instant::now() + each;
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        Progress { to: Some(to), thread: Some(thread) }
    }

    /// What it does from now on.
    pub fn now(&self, what: String) {
        if let Some(to) = &self.to {
            let _ = to.send(what);
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        self.to = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn says_what_it_does_while_it_runs() {
        let said = Arc::new(Mutex::new(Vec::new()));
        let run = |each: u64, work: u64| {
            let to = said.clone();
            let p = Progress::every(Duration::from_millis(each), "first", move |l| to.lock().unwrap().push(l));
            p.now("reading 3 of 12".into());
            std::thread::sleep(Duration::from_millis(work));
            drop(p);
            std::mem::take(&mut *said.lock().unwrap())
        };
        assert_eq!(run(60_000, 1), [] as [String; 0], "a short run says nothing");
        assert_eq!(run(20, 200).first().map(String::as_str), Some("waterline: reading 3 of 12 (0 s)"));
    }
}
