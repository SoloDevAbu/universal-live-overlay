//! The log file: what went wrong, for a user who asks for help. It stays on
//! the computer and is never sent anywhere.
//!
//! What may be in it is decided where something is logged: no window titles,
//! no names the user gave, nothing from the screen (see `docs/ARCHITECTURE.md`).
//! This module adds what can be ensured in one place:
//!
//! - Only the app's own crates are heard. Libraries log addresses and file
//!   names of their own accord.
//! - The user's home directory, which carries the user name, is written as
//!   `~` wherever it turns up.
//! - The file has a largest size, and one that repeats itself is cut off, so
//!   an error in every frame neither fills the disk nor keeps it busy.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use tracing::callsite::Identifier;
use tracing::{Event, Level, Metadata, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::{Context, Filter, SubscriberExt};

const FILE: &str = "app.log";
/// The full file of before. There is one, so the log takes at most twice
/// [`MAX_FILE_BYTES`].
const PREVIOUS_FILE: &str = "app.previous.log";
const MAX_FILE_BYTES: u64 = 512 * 1024;

/// How often one place in the code may log within [`REPEAT_WINDOW`].
const REPEAT_LIMIT: u32 = 20;
const REPEAT_WINDOW: Duration = Duration::from_secs(10 * 60);

/// Starts writing the log to `directory`. The app runs without a log when
/// that is not possible. Only the first call has an effect.
pub fn start(directory: &Path) {
    let Ok(file) = LogFile::open(directory, MAX_FILE_BYTES) else {
        return;
    };
    let writer = LogWriter::new(file, home_directory());
    if tracing::subscriber::set_global_default(subscriber(writer)).is_err() {
        return;
    }
    // The message of a panic can hold anything, so only the place is kept.
    let earlier = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        if let Some(place) = panic.location() {
            tracing::error!(file = place.file(), line = place.line(), "the app panicked");
        }
        earlier(panic);
    }));
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        system = std::env::consts::OS,
        "started"
    );
}

fn home_directory() -> Option<String> {
    let variable = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var(variable).ok()
}

/// Everything between a log call and the bytes that are written.
fn subscriber<W: Write + Send + 'static>(
    writer: LogWriter<W>,
) -> impl Subscriber + Send + Sync + 'static {
    tracing_subscriber::registry().with(
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(writer)
            .with_filter(OwnEvents::default()),
    )
}

/// Lets through what the app's own crates log from "info" up, and no place
/// in the code more often than the limit.
#[derive(Debug, Default)]
struct OwnEvents {
    /// Per place: when the count began, and how many there were since.
    seen: Mutex<HashMap<Identifier, (Instant, u32)>>,
}

impl OwnEvents {
    fn wants(metadata: &Metadata<'_>) -> bool {
        metadata.target().starts_with("ulo_") && *metadata.level() <= Level::INFO
    }

    fn admit(&self, place: Identifier, now: Instant) -> bool {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let (since, count) = seen.entry(place).or_insert((now, 0));
        if now.duration_since(*since) >= REPEAT_WINDOW {
            (*since, *count) = (now, 0);
        }
        *count = count.saturating_add(1);
        *count <= REPEAT_LIMIT
    }
}

impl<S: Subscriber> Filter<S> for OwnEvents {
    fn enabled(&self, metadata: &Metadata<'_>, _: &Context<'_, S>) -> bool {
        Self::wants(metadata)
    }

    fn event_enabled(&self, event: &Event<'_>, _: &Context<'_, S>) -> bool {
        self.admit(event.metadata().callsite(), Instant::now())
    }
}

/// Takes finished lines, removes the home directory and passes them on.
struct LogWriter<W> {
    out: Mutex<W>,
    /// The home directory as it can be spelled, in lower case.
    home: Vec<String>,
}

impl<W> LogWriter<W> {
    fn new(out: W, home: Option<String>) -> Self {
        let mut spellings = Vec::new();
        // "/" is the home of some system users and stands for nothing.
        // Letter by letter, as the lines are compared: a whole word can come
        // out differently (a Greek one that ends in a sigma does).
        let lower = |home: &str| {
            home.chars()
                .flat_map(char::to_lowercase)
                .collect::<String>()
        };
        if let Some(home) = home.map(|home| lower(home.trim_end_matches(['/', '\\'])))
            && home.len() > 1
        {
            // A debug text doubles the backslashes of a Windows path.
            spellings.push(home.replace('\\', "\\\\"));
            spellings.push(home.replace('\\', "/"));
            spellings.push(home);
        }
        Self {
            out: Mutex::new(out),
            home: spellings,
        }
    }

    fn clean(&self, line: &str) -> String {
        let mut line = line.to_owned();
        for home in &self.home {
            let mut from = 0;
            // Compared without regard to case, as Windows and macOS do.
            while let Some((start, end)) = find_ignoring_case(&line, from, home) {
                line.replace_range(start..end, "~");
                from = start + 1;
            }
        }
        line
    }
}

/// The first place from `from` on where `text` says `needle`, which is in
/// lower case.
fn find_ignoring_case(text: &str, from: usize, needle: &str) -> Option<(usize, usize)> {
    text[from..].char_indices().find_map(|(at, _)| {
        let start = from + at;
        Some((start, start + matching_length(&text[start..], needle)?))
    })
}

/// How much of the beginning of `text` says `needle`. That can be another
/// length than the needle's: some letters get longer in lower case.
fn matching_length(text: &str, needle: &str) -> Option<usize> {
    let mut missing = needle;
    for (at, letter) in text.char_indices() {
        if missing.is_empty() {
            return Some(at);
        }
        for lower in letter.to_lowercase() {
            missing = missing.strip_prefix(lower)?;
        }
    }
    missing.is_empty().then_some(text.len())
}

impl<'a, W: Write + 'a> MakeWriter<'a> for LogWriter<W> {
    type Writer = LineWriter<'a, W>;

    fn make_writer(&'a self) -> Self::Writer {
        LineWriter(self)
    }
}

/// The formatter hands over each line in one piece.
struct LineWriter<'a, W>(&'a LogWriter<W>);

impl<W: Write> Write for LineWriter<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let line = self.0.clean(&String::from_utf8_lossy(bytes));
        self.0
            .out
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write_all(line.as_bytes())?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The file on disk. When it is full it takes the place of the previous one
/// and a new one begins.
struct LogFile {
    directory: PathBuf,
    file: File,
    written: u64,
    limit: u64,
}

impl LogFile {
    fn open(directory: &Path, limit: u64) -> io::Result<Self> {
        std::fs::create_dir_all(directory)?;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(directory.join(FILE))?;
        Ok(Self {
            directory: directory.to_owned(),
            written: file.metadata()?.len(),
            file,
            limit,
        })
    }

    fn begin_new_file(&mut self) -> io::Result<()> {
        let path = self.directory.join(FILE);
        // Copied and emptied, not renamed: Windows does not rename an open file.
        std::fs::copy(&path, self.directory.join(PREVIOUS_FILE))?;
        // Through a handle of its own: on Windows one for appending may not empty
        // the file. What is appended after this starts at the beginning.
        OpenOptions::new().write(true).truncate(true).open(&path)?;
        self.written = 0;
        Ok(())
    }
}

impl Write for LogFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.written > 0
            && self.written + bytes.len() as u64 > self.limit
            && self.begin_new_file().is_err()
        {
            // Better no more log than one without a limit.
            return Ok(bytes.len());
        }
        self.file.write_all(bytes)?;
        self.written += bytes.len() as u64;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
pub mod testing {
    use std::sync::{Arc, LazyLock, Mutex, PoisonError};

    use super::*;

    #[derive(Clone, Default)]
    pub struct Memory(Arc<Mutex<Vec<u8>>>);

    impl Memory {
        pub fn text(&self) -> String {
            let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            String::from_utf8_lossy(&bytes).into_owned()
        }
    }

    impl Write for Memory {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The log of this whole test run, from all threads. Every call returns
    /// the same one; look for texts that only one test uses.
    pub fn of_this_run() -> Memory {
        static LOG: LazyLock<Memory> = LazyLock::new(|| {
            let memory = Memory::default();
            tracing::subscriber::set_global_default(subscriber(LogWriter::new(
                memory.clone(),
                home_directory(),
            )))
            .expect("no other test sets a global log");
            memory
        });
        LOG.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Memory;
    use super::*;

    fn log_with_home(home: &str, log: impl FnOnce()) -> String {
        let memory = Memory::default();
        let writer = LogWriter::new(memory.clone(), Some(home.to_owned()));
        tracing::subscriber::with_default(subscriber(writer), log);
        memory.text()
    }

    #[test]
    fn only_the_apps_own_crates_are_heard_from_info_up() {
        let text = log_with_home("/home/someone", || {
            tracing::error!(target: "reqwest::connect", "library text");
            tracing::debug!("too detailed");
            tracing::info!("worth knowing");
            tracing::warn!(target: "ulo_core::engine", code = 5, "went wrong");
        });
        assert!(!text.contains("library text"), "{text}");
        assert!(!text.contains("too detailed"), "{text}");
        assert!(text.contains("worth knowing"), "{text}");
        assert!(text.contains("went wrong code=5"), "{text}");
        assert_eq!(text.lines().count(), 2, "{text}");
        assert!(!text.contains('\u{1b}'), "no colour codes in a file");
    }

    #[test]
    fn the_home_directory_is_never_written() {
        let text = log_with_home("/home/Someone/", || {
            tracing::warn!(path = "/home/someone/data/app.db", "a");
            tracing::warn!("in /HOME/SOMEONE and /home/Someone twice");
        });
        assert!(!text.to_lowercase().contains("someone"), "{text}");
        assert!(text.contains("~/data/app.db"), "{text}");
        assert!(text.contains("in ~ and ~ twice"), "{text}");

        let text = log_with_home(r"C:\Users\Jörg İ", || {
            tracing::warn!(path = ?r"C:\Users\Jörg İ\AppData", "debug text");
            tracing::warn!(r"plain c:\users\jörg İ\x and C:/Users/Jörg İ/y");
            tracing::warn!("ümläuts İİİ stay as they are");
        });
        assert!(!text.to_lowercase().contains("jörg"), "{text}");
        assert!(text.contains("ümläuts İİİ stay"), "{text}");

        let text = log_with_home(r"C:\Users\ΓΙΩΡΓΟΣ", || {
            tracing::warn!(r"in C:\Users\ΓΙΩΡΓΟΣ\AppData");
        });
        assert!(text.contains(r"in ~\AppData"), "{text}");
    }

    #[test]
    fn a_home_that_says_nothing_is_not_replaced() {
        for home in ["", "/", "\\"] {
            let text = log_with_home(home, || tracing::warn!("a/b c\\d"));
            assert!(text.contains("a/b c\\d"), "{home:?}: {text}");
        }
    }

    #[test]
    fn one_place_cannot_flood_the_log() {
        let text = log_with_home("/home/someone", || {
            for frame in 0..1000 {
                tracing::warn!(frame, "a frame was not drawn");
            }
            tracing::warn!("another place is still heard");
        });
        assert_eq!(
            text.matches("a frame was not drawn").count(),
            REPEAT_LIMIT as usize
        );
        assert!(text.contains("another place is still heard"));
    }

    #[test]
    fn a_place_is_heard_again_after_a_while() {
        let filter = OwnEvents::default();
        let place = {
            // Any callsite will do.
            static META: std::sync::OnceLock<Identifier> = std::sync::OnceLock::new();
            struct Take;
            impl<S: Subscriber> Layer<S> for Take {
                fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
                    let _ = META.set(event.metadata().callsite());
                }
            }
            tracing::subscriber::with_default(tracing_subscriber::registry().with(Take), || {
                tracing::error!("x");
            });
            META.get().expect("an event").clone()
        };
        let start = Instant::now();
        for _ in 0..REPEAT_LIMIT {
            assert!(filter.admit(place.clone(), start));
        }
        assert!(!filter.admit(place.clone(), start));
        assert!(filter.admit(place, start + REPEAT_WINDOW));
    }

    #[test]
    fn the_file_never_grows_past_its_limit() {
        let directory = std::env::temp_dir().join(format!("ulo-log-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let size = |name: &str| std::fs::metadata(directory.join(name)).map_or(0, |m| m.len());

        let mut file = LogFile::open(&directory, 100).expect("open");
        for number in 0..50 {
            writeln!(file, "line {number:04}").expect("write");
            assert!(size(FILE) <= 100);
            assert!(size(PREVIOUS_FILE) <= 100);
        }
        drop(file);
        let read = |name: &str| std::fs::read_to_string(directory.join(name)).expect("read");
        assert!(read(FILE).ends_with("line 0049\n"));
        let all = read(PREVIOUS_FILE) + &read(FILE);
        assert!(all.contains("line 0040\nline 0041\n"), "{all}");

        // A second run goes on where the first one stopped.
        let mut file = LogFile::open(&directory, 100).expect("reopen");
        writeln!(file, "second run").expect("write");
        drop(file);
        let all = read(PREVIOUS_FILE) + &read(FILE);
        assert!(all.contains("line 0049\n"), "{all}");
        assert!(all.ends_with("second run\n"), "{all}");
        std::fs::remove_dir_all(&directory).expect("clean up");
    }
}
