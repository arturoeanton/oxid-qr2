//! Currículum precargado: cada `.qr2` de `examples_qr2/` es una lección.
//!
//! El IDE no sabe de qué trata ninguna: los metadatos viajan en el propio
//! archivo, en un encabezado de comentarios
//!
//! ```text
//! //! titulo: 2 · Bell y colapso fantasmal
//! //! backend: exact
//! //! tarjeta: Texto que se muestra en la bitácora al abrir la lección.
//! //! sigue: Por qué la próxima lección viene después de ésta.
//! ```
//!
//! y la interfaz propia de una lección (si la tiene) se declara con `ui` en el
//! mismo programa. `build.rs` embebe la carpeta completa en el binario.
//!
//! Cada lección existe una vez por idioma: `02_bell.es.qr2` y
//! `02_bell.en.qr2` tienen el MISMO código y distinto texto (comentarios,
//! mensajes de `breakpoint`, encabezado; en inglés las claves del encabezado
//! son `title`, `card`, `next` y `noise`). Lo mismo los paneles `.html`. Un
//! test compara las dos versiones para que no se separen.

include!(concat!(env!("OUT_DIR"), "/lessons.rs"));

/// Idiomas en los que puede venir una lección. El primero es el de origen.
pub const LANGUAGES: &[&str] = &["es", "en"];

pub struct Example {
    /// Nombre del archivo sin idioma ni extensión: igual en todos los idiomas.
    pub id: String,
    /// Nombre del archivo tal cual (`….es.qr2`, `….en.qasm`).
    pub file: String,
    /// `"es"` o `"en"`.
    pub lang: String,
    pub title: String,
    /// Backend recomendado (uno de los nombres que acepta `parse_backend`).
    pub backend: String,
    /// Ruido sugerido por la lección (`//! ruido: p1 p2 lectura`), si lo pide.
    pub noise: Option<[f64; 3]>,
    /// Tarjeta explicativa que se muestra en la bitácora.
    pub card: String,
    /// El hilo del recorrido: qué se aprendió y por qué sigue la próxima lección.
    pub next: String,
    pub source: String,
}

/// Lee `//! clave: valor` del encabezado de una lección (la clave puede
/// estar en cualquiera de los idiomas: `titulo` o `title`).
fn header(source: &str, keys: &[&str]) -> Option<String> {
    source
        .lines()
        .take_while(|l| l.starts_with("//!"))
        .find_map(|l| keys.iter().find_map(|key| l[3..].trim().strip_prefix(key)?.trim_start().strip_prefix(':').map(|v| v.trim().to_string())))
}

/// `"02_bell.es.qr2"` → (`"02_bell"`, `"es"`). Sin idioma en el nombre, español.
fn split_name(name: &str) -> Option<(&str, &str)> {
    let stem = name.strip_suffix(".qr2").or_else(|| name.strip_suffix(".qasm"))?;
    Some(LANGUAGES.iter().find_map(|lang| stem.strip_suffix(lang)?.strip_suffix('.').map(|id| (id, *lang))).unwrap_or((stem, "es")))
}

/// Todas las lecciones, en todos los idiomas.
pub fn every() -> Vec<Example> {
    FILES
        .iter()
        .filter_map(|(name, source)| {
            let (id, lang) = split_name(name)?;
            Some(Example {
                id: id.to_string(),
                file: name.to_string(),
                lang: lang.to_string(),
                title: header(source, &["titulo", "title"]).unwrap_or_else(|| id.to_string()),
                backend: header(source, &["backend"]).unwrap_or_else(|| "exact".into()),
                noise: header(source, &["ruido", "noise"]).and_then(|text| {
                    let v: Vec<f64> = text.split_whitespace().filter_map(|x| x.parse().ok()).collect();
                    <[f64; 3]>::try_from(v).ok()
                }),
                card: header(source, &["tarjeta", "card"]).unwrap_or_default(),
                next: header(source, &["sigue", "next"]).unwrap_or_default(),
                source: source.to_string(),
            })
        })
        .collect()
}

/// Las lecciones en un idioma; la que no esté traducida viene en español.
pub fn in_language(lang: &str) -> Vec<Example> {
    let mut all = every();
    let translated: Vec<String> = all.iter().filter(|e| e.lang == lang).map(|e| e.id.clone()).collect();
    all.retain(|e| e.lang == lang || (e.lang == "es" && !translated.contains(&e.id)));
    all
}

/// Las lecciones en su idioma de origen (español).
pub fn all() -> Vec<Example> {
    in_language("es")
}

/// Resuelve la ruta de un `ui x = html "ruta.html";`.
///
/// Primero los paneles embebidos; después, archivos del directorio de trabajo
/// (o de `OXID_UI_DIR`), para programas propios. El compilador ya rechazó
/// rutas absolutas o con `..`, así que no se puede salir de esa carpeta.
pub fn panel_asset(path: &str) -> Option<String> {
    if let Some((_, html)) = FILES.iter().find(|(name, _)| *name == path) {
        return Some(html.to_string());
    }
    let base = std::env::var("OXID_UI_DIR").unwrap_or_else(|_| ".".into());
    std::fs::read_to_string(std::path::Path::new(&base).join(path)).ok()
}

/// Lo que queda de un archivo al quitarle todo lo que se puede traducir.
/// Dos versiones de una lección tienen que dar el mismo esqueleto.
pub mod skeleton {
    /// Esqueleto y lista de textos entre comillas (en orden de aparición).
    #[derive(Default, Debug, PartialEq)]
    pub struct Parts {
        pub code: String,
        pub strings: Vec<String>,
    }

    fn starts(s: &[char], i: usize, pat: &str) -> bool {
        pat.chars().enumerate().all(|(k, c)| s.get(i + k) == Some(&c))
    }

    /// Lee un texto entre `quote` desde `i` (que apunta a la comilla de
    /// apertura). Devuelve el contenido y la posición siguiente al cierre.
    fn quoted(s: &[char], i: usize, quote: char) -> (String, usize) {
        let (mut j, mut out) = (i + 1, String::new());
        while j < s.len() && s[j] != quote {
            if s[j] == '\\' && j + 1 < s.len() {
                out.push(s[j]);
                j += 1;
            }
            out.push(s[j]);
            j += 1;
        }
        (out, j + 1)
    }

    /// Un programa `.qr2` u OpenQASM: sin comentarios ni espacios, con los
    /// mensajes reemplazados por `S` y los paneles en línea por su esqueleto.
    pub fn program(source: &str) -> Parts {
        let s: Vec<char> = source.chars().collect();
        let (mut out, mut i) = (Parts::default(), 0);
        while i < s.len() {
            if starts(&s, i, "//") {
                while i < s.len() && s[i] != '\n' {
                    i += 1;
                }
            } else if starts(&s, i, "/*") {
                while i < s.len() && !starts(&s, i, "*/") {
                    i += 1;
                }
                i += 2;
            } else if starts(&s, i, "\"\"\"") {
                let end = (i + 3..s.len()).find(|&j| starts(&s, j, "\"\"\"")).unwrap_or(s.len());
                let inner: String = s[i + 3..end].iter().collect();
                out.code += "H{";
                html_into(&inner, &mut out);
                out.code += "}";
                i = end + 3;
            } else if s[i] == '"' {
                let (text, next) = quoted(&s, i, '"');
                // La ruta de un panel es código, salvo por el idioma.
                if text.ends_with(".html") || text.ends_with(".inc") {
                    out.code += &format!("\"{}\"", text.replace(".es.", ".").replace(".en.", "."));
                } else {
                    out.code.push('S');
                    out.strings.push(text);
                }
                i = next;
            } else {
                if !s[i].is_whitespace() {
                    out.code.push(s[i]);
                }
                i += 1;
            }
        }
        out
    }

    /// Un panel HTML: etiquetas con los atributos que importan al código,
    /// estilos tal cual, y el esqueleto de cada `<script>`. El texto visible no cuenta.
    pub fn html(source: &str) -> Parts {
        let mut out = Parts::default();
        html_into(source, &mut out);
        out
    }

    fn html_into(source: &str, out: &mut Parts) {
        const KEPT: &[&str] = &["id", "class", "type", "name", "for", "min", "max", "step", "href", "src", "colspan", "rowspan", "style", "width", "height", "viewBox"];
        let s: Vec<char> = source.chars().collect();
        let mut i = 0;
        while i < s.len() {
            if starts(&s, i, "<!--") {
                while i < s.len() && !starts(&s, i, "-->") {
                    i += 1;
                }
                i += 3;
            } else if s[i] == '<' && s.get(i + 1).is_some_and(|c| c.is_ascii_alphabetic() || *c == '/') {
                // Una etiqueta: nombre y atributos.
                let mut j = i + 1;
                let mut name = String::new();
                while j < s.len() && (s[j].is_ascii_alphanumeric() || s[j] == '/' || s[j] == '-') {
                    name.push(s[j].to_ascii_lowercase());
                    j += 1;
                }
                out.code += &format!("<{name}");
                while j < s.len() && s[j] != '>' {
                    if s[j].is_whitespace() || s[j] == '/' {
                        j += 1;
                        continue;
                    }
                    let mut attr = String::new();
                    while j < s.len() && !s[j].is_whitespace() && s[j] != '=' && s[j] != '>' {
                        attr.push(s[j]);
                        j += 1;
                    }
                    let mut value = String::new();
                    if s.get(j) == Some(&'=') {
                        j += 1;
                        if matches!(s.get(j), Some('"' | '\'')) {
                            let (v, next) = quoted(&s, j, s[j]);
                            value = v;
                            j = next;
                        } else {
                            while j < s.len() && !s[j].is_whitespace() && s[j] != '>' {
                                value.push(s[j]);
                                j += 1;
                            }
                        }
                    }
                    // `value` cuenta sólo si es un número: un texto de ejemplo se puede traducir.
                    let keep = KEPT.contains(&attr.as_str()) || attr.starts_with("data-") || attr.starts_with("on") || (attr == "value" && value.trim().parse::<f64>().is_ok());
                    if keep {
                        if attr.starts_with("on") {
                            let mut handler = Parts::default();
                            js_into(&value.chars().collect::<Vec<_>>(), &mut handler);
                            out.code += &format!(" {attr}={}", handler.code);
                            out.strings.extend(handler.strings);
                        } else {
                            out.code += &format!(" {attr}={}", value.split_whitespace().collect::<Vec<_>>().join(" "));
                        }
                    }
                }
                out.code.push('>');
                i = j + 1;
                // El contenido de <script> y <style> es código.
                for (tag, is_js) in [("script", true), ("style", false)] {
                    if name == tag {
                        let close = format!("</{tag}");
                        let end = (i..s.len()).find(|&k| starts(&s, k, &close)).unwrap_or(s.len());
                        if is_js {
                            js_into(&s[i..end], out);
                        } else {
                            out.code.extend(s[i..end].iter().filter(|c| !c.is_whitespace()));
                        }
                        i = end;
                    }
                }
            } else {
                i += 1; // texto visible
            }
        }
    }

    fn js_into(s: &[char], out: &mut Parts) {
        let mut i = 0;
        while i < s.len() {
            if starts(s, i, "//") && (i == 0 || s[i - 1] != ':') {
                while i < s.len() && s[i] != '\n' {
                    i += 1;
                }
            } else if starts(s, i, "/*") {
                while i < s.len() && !starts(s, i, "*/") {
                    i += 1;
                }
                i += 2;
            } else if s[i] == '\'' || s[i] == '"' {
                let (text, next) = quoted(s, i, s[i]);
                out.code.push('S');
                out.strings.push(text);
                i = next;
            } else if s[i] == '`' {
                // Plantilla: el texto no cuenta, las expresiones `${…}` sí.
                out.code.push('T');
                let (mut j, mut text) = (i + 1, String::new());
                while j < s.len() && s[j] != '`' {
                    if s[j] == '\\' {
                        j += 2;
                    } else if starts(s, j, "${") {
                        let (mut depth, start) = (1, j + 2);
                        j += 2;
                        while j < s.len() && depth > 0 {
                            match s[j] {
                                '{' => depth += 1,
                                '}' => depth -= 1,
                                _ => {}
                            }
                            j += 1;
                        }
                        out.code += "${";
                        js_into(&s[start..j - 1], out);
                        out.code.push('}');
                    } else {
                        text.push(s[j]);
                        j += 1;
                    }
                }
                // Una plantilla suele traer HTML: sus etiquetas también son código.
                if text.contains('<') {
                    let mut inner = Parts::default();
                    html_into(&text, &mut inner);
                    out.code += &inner.code;
                }
                i = j + 1;
            } else {
                if !s[i].is_whitespace() {
                    out.code.push(s[i]);
                }
                i += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::skeleton;

    /// Dónde empiezan a diferir dos esqueletos, con un poco de contexto.
    fn first_difference(a: &str, b: &str) -> String {
        let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
        let at = a.iter().zip(&b).position(|(x, y)| x != y).unwrap_or(a.len().min(b.len()));
        let show = |s: &[char]| s[at.saturating_sub(50)..(at + 50).min(s.len())].iter().collect::<String>();
        format!("\n  es: …{}…\n  en: …{}…", show(&a), show(&b))
    }

    /// Las dos versiones de una lección (o de un panel) tienen el mismo
    /// código: sólo cambian los comentarios, los mensajes y el texto visible.
    #[test]
    fn las_dos_versiones_tienen_el_mismo_codigo() {
        let spanish: Vec<&(&str, &str)> = super::FILES.iter().filter(|(name, _)| name.contains(".es.")).collect();
        assert!(spanish.len() >= 31, "faltan lecciones o paneles en español");
        let mut pairs = 0;
        for (name, es) in spanish {
            let other = name.replace(".es.", ".en.");
            let Some((_, en)) = super::FILES.iter().find(|(n, _)| *n == other) else { continue };
            pairs += 1;
            let (a, b) = if name.ends_with(".html") { (skeleton::html(es), skeleton::html(en)) } else { (skeleton::program(es), skeleton::program(en)) };
            assert!(a.code == b.code, "{name} y {other} no tienen el mismo código:{}", first_difference(&a.code, &b.code));
            // Un texto entre comillas que el código usa como nombre (un id, un
            // parámetro, un evento) no se traduce.
            for (x, y) in a.strings.iter().zip(&b.strings) {
                let word = x.trim_start_matches(['#', '.']);
                let looks_like_a_name = !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
                let used = [format!("id=\"{word}\""), format!("name=\"{word}\""), format!("param {word} "), format!("data-{word}"), format!("ui {word} ")];
                if x != y && looks_like_a_name && used.iter().any(|u| es.contains(u.as_str())) {
                    panic!("{other}: el texto `{x}` es un nombre que usa el código y aparece cambiado a `{y}`");
                }
            }
            // Y la versión en inglés está, de verdad, en inglés.
            let padded = format!(" {} ", en.to_lowercase().replace(['\n', ',', '.', ':', '(', ')'], " "));
            let left: Vec<&str> = [" que ", " los ", " las ", " una ", " para ", " del ", " qué ", " más ", " está ", " cada "].into_iter().filter(|w| padded.contains(w)).collect();
            assert!(left.len() <= 1, "{other} tiene texto sin traducir (palabras: {left:?})");
        }
        println!("{pairs} pares comparados");
    }

    /// Las lecciones traducidas declaran lo mismo en el encabezado.
    #[test]
    fn el_encabezado_coincide_entre_idiomas() {
        let all = super::every();
        for en in all.iter().filter(|e| e.lang == "en") {
            let es = all.iter().find(|e| e.lang == "es" && e.id == en.id).unwrap_or_else(|| panic!("{}: no existe la versión en español", en.file));
            assert_eq!(es.backend, en.backend, "{}: otro backend", en.file);
            assert_eq!(es.noise, en.noise, "{}: otro ruido", en.file);
            assert!(en.title != en.id && en.card.len() > 40 && en.next.len() > 40, "{}: faltan `//! title:`, `//! card:` o `//! next:`", en.file);
            assert_eq!(es.title.split('·').next(), en.title.split('·').next(), "{}: otro número de lección", en.file);
        }
        // En inglés, lo que no esté traducido aparece en español: nunca falta una lección.
        assert_eq!(super::in_language("en").len(), super::all().len());
        assert_eq!(super::in_language("en").iter().map(|e| e.id.clone()).collect::<Vec<_>>(), super::all().iter().map(|e| e.id.clone()).collect::<Vec<_>>());
    }


    /// El recorrido no tiene huecos: cada lección tiene título, tarjeta y
    /// la frase que la une con la siguiente.
    #[test]
    fn cada_leccion_dice_que_sigue() {
        let all = super::all();
        assert!(all.len() >= 24);
        for e in &all {
            assert!(!e.title.is_empty() && e.title != e.id, "{}: falta `//! titulo:`", e.file);
            assert!(e.card.len() > 40, "{}: falta `//! tarjeta:`", e.file);
            assert!(e.next.len() > 40 && e.next.ends_with('.'), "{}: falta `//! sigue:`", e.file);
        }
    }
}
