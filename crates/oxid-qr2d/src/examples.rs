//! Built-in curriculum: every `.qr2` in `examples_qr2/` is a lesson.
//!
//! The IDE does not know what any of them is about: the metadata travels in
//! the file itself, in a header of comments
//!
//! ```text
//! //! title: 2 · Bell pairs and spooky collapse
//! //! backend: exact
//! //! noise: 0.04 0 0          (optional: 1 qubit, 2 qubits, readout)
//! //! card: Text shown in the log when the lesson opens.
//! //! next: Why the next lesson follows this one.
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
    /// Recommended backend (one of the names `parse_backend` accepts).
    pub backend: String,
    /// Noise the lesson suggests (`//! noise: p1 p2 readout`), if it asks for any.
    pub noise: Option<[f64; 3]>,
    /// Explanatory card shown in the log.
    pub card: String,
    /// The thread of the path: what was learnt and why the next lesson follows.
    pub next: String,
    pub source: String,
}

/// Reads `//! key: value` from a lesson's header.
fn header(source: &str, key: &str) -> Option<String> {
    source
        .lines()
        .take_while(|l| l.starts_with("//!"))
        .find_map(|l| l[3..].trim().strip_prefix(key)?.trim_start().strip_prefix(':').map(|v| v.trim().to_string()))
}

pub fn all() -> Vec<Example> {
    FILES
        .iter()
        .filter_map(|(name, source)| {
            let id = name.strip_suffix(".qr2").or_else(|| name.strip_suffix(".qasm"))?;
            Some(Example {
                id: id.to_string(),
                file: name.to_string(),
                title: header(source, "title").unwrap_or_else(|| id.to_string()),
                backend: header(source, "backend").unwrap_or_else(|| "exact".into()),
                noise: header(source, "noise").and_then(|text| {
                    let v: Vec<f64> = text.split_whitespace().filter_map(|x| x.parse().ok()).collect();
                    <[f64; 3]>::try_from(v).ok()
                }),
                card: header(source, "card").unwrap_or_default(),
                next: header(source, "next").unwrap_or_default(),
                source: source.to_string(),
            })
        })
        .collect()
}

/// Resolves the path of a `ui x = html "path.html";`.
///
/// Embedded panels first; then files of the working directory (or of
/// `OXID_UI_DIR`), for the user's own programs. The compiler has already
/// rejected absolute paths and `..`, so nothing outside that folder is reachable.
pub fn panel_asset(path: &str) -> Option<String> {
    if let Some((_, html)) = FILES.iter().find(|(name, _)| *name == path) {
        return Some(html.to_string());
    }
    let base = std::env::var("OXID_UI_DIR").unwrap_or_else(|_| ".".into());
    std::fs::read_to_string(std::path::Path::new(&base).join(path)).ok()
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
            assert!(e.card.len() > 40, "{}: missing `//! card:`", e.file);
            assert!(e.next.len() > 40 && e.next.ends_with('.'), "{}: missing `//! next:`", e.file);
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
