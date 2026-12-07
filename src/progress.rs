//! One place for the pipeline to report what it is doing. On the command line it prints; in the window
//! it feeds a progress bar and a hidden log, so nothing scrolls past the user.

use std::sync::Arc;

#[derive(Clone, Debug)]
pub enum Event {
    /// Step `n` of `of` has started.
    Step { n: u8, of: u8, label: String },
    /// A line of detail (kept in the log, not shown by default in the window).
    Line(String),
}

#[derive(Clone, Default)]
pub struct Reporter {
    sink: Option<Arc<dyn Fn(Event) + Send + Sync>>,
}

impl Reporter {
    /// Print to stdout (command-line use).
    pub fn console() -> Self {
        Reporter { sink: None }
    }

    /// Send everything to `f` and print nothing.
    pub fn with(f: impl Fn(Event) + Send + Sync + 'static) -> Self {
        Reporter { sink: Some(Arc::new(f)) }
    }

    /// True when output goes to a window rather than a terminal.
    pub fn is_quiet(&self) -> bool {
        self.sink.is_some()
    }

    pub fn line(&self, s: impl Into<String>) {
        let s = s.into();
        match &self.sink {
            Some(f) => f(Event::Line(s)),
            None => println!("{s}"),
        }
    }

    pub fn step(&self, n: u8, of: u8, label: &str) {
        match &self.sink {
            Some(f) => f(Event::Step { n, of, label: label.to_string() }),
            None => println!("== [{n}/{of}] {label}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn sink_receives_events_and_is_quiet() {
        let got: Arc<Mutex<Vec<Event>>> = Arc::new(Mutex::new(vec![]));
        let g = got.clone();
        let r = Reporter::with(move |e| g.lock().unwrap().push(e));
        assert!(r.is_quiet());
        r.step(1, 5, "Decompile");
        r.line("hello");
        let v = got.lock().unwrap();
        assert!(matches!(&v[0], Event::Step { n: 1, of: 5, .. }));
        assert!(matches!(&v[1], Event::Line(s) if s == "hello"));
        assert!(!Reporter::console().is_quiet());
    }
}
