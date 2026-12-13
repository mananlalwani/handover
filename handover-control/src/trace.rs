// Only compiled into the synthetic GTK test binary. Names must be static
// operation descriptions or fixture labels, never model contents.
use std::time::Instant;

static ORIGIN: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

pub(crate) struct Span {
    start: Instant,
    name: String,
}

impl Span {
    pub(crate) fn new(name: impl Into<String>) -> Option<Self> {
        std::env::var_os("HANDOVER_TRACE")?;
        ORIGIN.get_or_init(Instant::now);
        Some(Self {
            name: name.into(),
            start: Instant::now(),
        })
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        let elapsed = self.start.elapsed();
        let start = self
            .start
            .duration_since(*ORIGIN.get().unwrap())
            .as_micros();
        eprintln!("HO_TRACE {} {} {}", start, elapsed.as_micros(), self.name);
    }
}
