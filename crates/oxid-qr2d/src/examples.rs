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

include!(concat!(env!("OUT_DIR"), "/lessons.rs"));

pub struct Example {
    /// Nombre del archivo sin extensión.
    pub id: String,
    /// Nombre del archivo tal cual (`.qr2` o `.qasm`).
    pub file: String,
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

/// Lee `//! clave: valor` del encabezado de una lección.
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
                title: header(source, "titulo").unwrap_or_else(|| id.to_string()),
                backend: header(source, "backend").unwrap_or_else(|| "exact".into()),
                noise: header(source, "ruido").and_then(|text| {
                    let v: Vec<f64> = text.split_whitespace().filter_map(|x| x.parse().ok()).collect();
                    <[f64; 3]>::try_from(v).ok()
                }),
                card: header(source, "tarjeta").unwrap_or_default(),
                next: header(source, "sigue").unwrap_or_default(),
                source: source.to_string(),
            })
        })
        .collect()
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

#[cfg(test)]
mod tests {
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
