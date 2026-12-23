//! Built-in curriculum: every `.qr2` in `examples_qr2/` is a lesson.
//!
//! The IDE does not know what any of them is about: the metadata travels in
//! the file itself, in a header of comments
//!
//! ```text
//! //! title: 2 · Bell pairs and spooky collapse
//! //! summary: One line for the picker: what it is about.
//! //! backend: exact
//! //! noise: 0.04 0 0          (optional: 1 qubit, 2 qubits, readout and, if wanted, damping)
//! //! card: Text shown in the log when the lesson opens.
//! //! next: Why the next lesson follows this one.
//! //! devices: ibm | Why not everywhere.   (optional: the providers whose devices it fits, or `none`)
//! ```
//!
//! and a lesson's own interface (if it has one) is declared with `ui` in the
//! same program. `build.rs` embeds the whole folder in the binary.

include!(concat!(env!("OUT_DIR"), "/lessons.rs"));

pub struct Example {
    /// File name without its extension.
    pub id: String,
    /// File name as it is (`.qr2` or `.qasm`).
    pub file: String,
    pub title: String,
    /// One line about it, for the card of the picker.
    pub summary: String,
    /// Recommended backend (one of the names `parse_backend` accepts).
    pub backend: String,
    /// Noise the lesson suggests (`//! noise: p1 p2 readout [damping]`), if it asks for any.
    pub noise: Option<[f64; 4]>,
    /// Explanatory card shown in the log.
    pub card: String,
    /// The thread of the path: what was learnt and why the next lesson follows.
    pub next: String,
    /// Providers whose devices can take the lesson as it is written.
    pub devices: Vec<String>,
    /// Why some provider is missing from `devices` (empty if none is).
    pub devices_why: String,
    pub source: String,
}

/// The providers of the remote devices dialog.
pub const PROVIDERS: [&str; 2] = ["ibm", "ionq"];

/// `//! devices: ibm | reason` → the providers and the reason; without the line, all of them.
fn devices(source: &str) -> (Vec<String>, String) {
    let Some(text) = header(source, "devices") else { return (PROVIDERS.map(String::from).to_vec(), String::new()) };
    let (names, why) = text.split_once('|').unwrap_or((&text, ""));
    (names.split_whitespace().filter(|n| *n != "none").map(String::from).collect(), why.trim().to_string())
}

/// Reads `//! key: value` from a lesson's header.
pub(crate) fn header(source: &str, key: &str) -> Option<String> {
    source
        .trim_start_matches('\u{feff}')
        .lines()
        .take_while(|l| l.starts_with("//!"))
        .find_map(|l| l[3..].trim().strip_prefix(key)?.trim_start().strip_prefix(':').map(|v| v.trim().to_string()))
}

pub fn all() -> Vec<Example> {
    FILES
        .iter()
        .filter_map(|(name, source)| {
            let id = name.strip_suffix(".qr2").or_else(|| name.strip_suffix(".qasm"))?;
            let (devices, devices_why) = devices(source);
            Some(Example {
                id: id.to_string(),
                file: name.to_string(),
                title: header(source, "title").unwrap_or_else(|| id.to_string()),
                summary: header(source, "summary").unwrap_or_default(),
                backend: header(source, "backend").unwrap_or_else(|| "exact".into()),
                noise: header(source, "noise").and_then(|text| noise_numbers(text.split_whitespace())),
                card: header(source, "card").unwrap_or_default(),
                next: header(source, "next").unwrap_or_default(),
                devices,
                devices_why,
                source: source.to_string(),
            })
        })
        .collect()
}

/// The form of a lesson, by the name of its file.
pub fn form(name: &str) -> Option<&'static str> {
    FILES.iter().find(|(file, _)| *file == name && file.ends_with(".html")).map(|(_, html)| *html)
}

/// Largest panel read from disk.
const MAX_PANEL: u64 = 4 << 20;

/// Resolves the path of a `ui x = html "path.html";`.
///
/// Embedded panels first; then files of the working directory (or of
/// `OXID_UI_DIR`), for the user's own programs. The compiler has already
/// rejected absolute paths and `..`; a link that leads outside is refused here.
/// Only `.html` files outside hidden folders: a program from somebody else must
/// not be able to read a key when the lab is started from the home directory.
pub fn panel_asset(path: &str) -> Option<String> {
    if let Some((_, html)) = FILES.iter().find(|(name, _)| *name == path) {
        return Some(html.to_string());
    }
    let base = std::env::var("OXID_UI_DIR").unwrap_or_else(|_| ".".into());
    let base = std::path::Path::new(&base).canonicalize().ok()?;
    let file = base.join(path).canonicalize().ok()?;
    let inside = file.strip_prefix(&base).ok()?;
    let hidden = inside.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.'));
    let html = inside.extension().is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"));
    if hidden || !html {
        return None;
    }
    let size = file.metadata().ok().filter(|m| m.is_file())?.len();
    (size <= MAX_PANEL).then(|| std::fs::read_to_string(&file).ok())?
}

/// Three probabilities (1-qubit gate, 2-qubit gate, readout) and an optional
/// fourth (amplitude damping, 0 if it is missing).
pub fn noise_numbers<'a>(parts: impl Iterator<Item = &'a str>) -> Option<[f64; 4]> {
    let v: Vec<f64> = parts.map(|x| x.trim().parse().ok().filter(|p| (0.0..=1.0).contains(p))).collect::<Option<_>>()?;
    match v[..] {
        [a, b, r] => Some([a, b, r, 0.0]),
        [a, b, r, d] => Some([a, b, r, d]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    /// The path has no gaps: every lesson has a title, a card and the
    /// sentence that links it to the next one.
    #[test]
    fn every_lesson_says_what_comes_next() {
        let all = super::all();
        assert!(all.len() >= 24);
        for e in &all {
            assert!(e.title != e.id, "{}: missing `//! title:`", e.file);
            assert!((30..=130).contains(&e.summary.chars().count()) && e.summary.ends_with('.'), "{}: `//! summary:` is one short sentence", e.file);
            assert!(e.card.len() > 40, "{}: missing `//! card:`", e.file);
            assert!(e.next.len() > 40 && e.next.ends_with('.'), "{}: missing `//! next:`", e.file);
            assert!(e.devices.iter().all(|d| super::PROVIDERS.contains(&d.as_str())), "{}: unknown provider in `//! devices:`", e.file);
            assert!((e.devices.len() == super::PROVIDERS.len()) == e.devices_why.is_empty(), "{}: `//! devices:` leaves a provider out and must say why", e.file);
        }
    }

    /// The lessons and their panels are written in English: these common
    /// Spanish words must not appear.
    #[test]
    fn lessons_are_in_english() {
        for (name, text) in super::FILES {
            let padded = format!(" {} ", text.to_lowercase().replace(['\n', ',', '.', ':', '(', ')'], " "));
            let left: Vec<&str> = [" que ", " los ", " las ", " una ", " para ", " del ", " qué ", " más ", " está ", " cada "].into_iter().filter(|w| padded.contains(w)).collect();
            assert!(left.is_empty(), "{name} has text in Spanish (words: {left:?})");
        }
    }
}
