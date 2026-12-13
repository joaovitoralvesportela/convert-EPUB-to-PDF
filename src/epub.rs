//! Leitor de EPUB: abre o ZIP, lê `container.xml` e o arquivo OPF
//! (metadados, manifesto e ordem de leitura / *spine*).

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::path::Path;

use percent_encoding::percent_decode_str;
use zip::ZipArchive;

use crate::error::{Error, Result};

/// Metadados Dublin Core do livro.
#[derive(Debug, Clone, Default)]
pub struct Metadata {
    pub title: String,
    pub authors: Vec<String>,
    pub language: Option<String>,
    pub publisher: Option<String>,
    pub description: Option<String>,
    pub identifier: Option<String>,
}

/// Item do manifesto (qualquer arquivo declarado no OPF).
#[derive(Debug, Clone)]
pub struct ManifestItem {
    pub id: String,
    /// Caminho completo dentro do ZIP, já normalizado.
    pub path: String,
    pub media_type: String,
    pub properties: Vec<String>,
}

/// Item da ordem de leitura.
#[derive(Debug, Clone)]
pub struct SpineItem {
    pub id: String,
    pub path: String,
    pub linear: bool,
}

/// Resumo do livro para exibir na interface.
#[derive(Debug, Clone)]
pub struct BookInfo {
    pub title: String,
    pub authors: Vec<String>,
    pub language: Option<String>,
    pub publisher: Option<String>,
    pub chapters: usize,
    /// Bytes da imagem de capa, se existir.
    pub cover: Option<Vec<u8>>,
}

/// Um EPUB aberto em memória.
pub struct Epub {
    archive: ZipArchive<Cursor<Vec<u8>>>,
    names: HashSet<String>,
    names_lower: HashMap<String, String>,
    pub opf_path: String,
    pub metadata: Metadata,
    pub manifest: HashMap<String, ManifestItem>,
    pub spine: Vec<SpineItem>,
    pub cover_id: Option<String>,
}

fn xml_options<'a>() -> roxmltree::ParsingOptions<'a> {
    roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() }
}

impl Epub {
    /// Abre um arquivo `.epub` do disco.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let bytes = std::fs::read(path)
            .map_err(|source| Error::OpenFile { path: path.display().to_string(), source })?;
        Self::from_bytes(bytes)
    }

    /// Abre um EPUB já carregado em memória.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        let archive = ZipArchive::new(Cursor::new(bytes))?;
        let mut names = HashSet::new();
        let mut names_lower = HashMap::new();
        for i in 0..archive.len() {
            if let Some(Ok(name)) = archive.name_for_index(i) {
                let name = name.into_owned();
                names_lower.insert(name.to_lowercase(), name.clone());
                names.insert(name);
            }
        }

        let mut epub = Epub {
            archive,
            names,
            names_lower,
            opf_path: String::new(),
            metadata: Metadata::default(),
            manifest: HashMap::new(),
            spine: Vec::new(),
            cover_id: None,
        };
        epub.load_package()?;
        Ok(epub)
    }

    // ── Acesso a arquivos ────────────────────────────────────────────────

    fn lookup_name(&self, path: &str) -> Option<String> {
        let p = path.trim_start_matches('/');
        if self.names.contains(p) {
            return Some(p.to_owned());
        }
        self.names_lower.get(&p.to_lowercase()).cloned()
    }

    /// Nomes de todas as entradas do ZIP (arquivos e pastas).
    pub fn entry_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.names.iter().cloned().collect();
        v.sort();
        v
    }

    /// Informa se o caminho existe no ZIP.
    pub fn contains(&self, path: &str) -> bool {
        self.lookup_name(path).is_some()
    }

    /// Lê um arquivo do EPUB como bytes.
    pub fn read_bytes(&mut self, path: &str) -> Result<Vec<u8>> {
        let name = self
            .lookup_name(path)
            .ok_or_else(|| Error::InvalidEpub(format!("arquivo ausente no EPUB: {path}")))?;
        let mut file = self.archive.by_name(&name)?;
        let mut buf = Vec::with_capacity(file.size() as usize);
        file.read_to_end(&mut buf)?;
        Ok(buf)
    }

    /// Lê um arquivo de texto (UTF-8, UTF-16 ou Windows-1252).
    pub fn read_text(&mut self, path: &str) -> Result<String> {
        Ok(decode_text(&self.read_bytes(path)?))
    }

    // ── Pacote OPF ───────────────────────────────────────────────────────

    fn load_package(&mut self) -> Result<()> {
        let container = self.read_text("META-INF/container.xml")?;
        let cdoc = roxmltree::Document::parse_with_options(&container, xml_options())
            .map_err(|source| Error::Xml { file: "META-INF/container.xml".into(), source })?;
        let opf_path = cdoc
            .descendants()
            .find(|n| n.has_tag_name("rootfile"))
            .and_then(|n| n.attribute("full-path"))
            .ok_or_else(|| Error::InvalidEpub("container.xml não aponta para um arquivo OPF".into()))?
            .to_owned();

        let opf_text = self.read_text(&opf_path)?;
        let odoc = roxmltree::Document::parse_with_options(&opf_text, xml_options())
            .map_err(|source| Error::Xml { file: opf_path.clone(), source })?;

        let mut meta = Metadata::default();
        let mut cover_meta: Option<String> = None;
        let mut manifest = HashMap::new();
        let mut spine = Vec::new();
        let mut itemrefs: Vec<(String, bool)> = Vec::new();

        for section in odoc.root_element().children().filter(|n| n.is_element()) {
            match section.tag_name().name() {
                "metadata" => {
                    for m in section.children().filter(|n| n.is_element()) {
                        let text = m.text().map(str::trim).filter(|s| !s.is_empty());
                        match (m.tag_name().name(), text) {
                            ("title", Some(t)) if meta.title.is_empty() => meta.title = t.to_owned(),
                            ("creator", Some(t)) => meta.authors.push(t.to_owned()),
                            ("language", Some(t)) if meta.language.is_none() => {
                                meta.language = Some(t.to_owned())
                            }
                            ("publisher", Some(t)) => meta.publisher = Some(t.to_owned()),
                            ("description", Some(t)) => meta.description = Some(t.to_owned()),
                            ("identifier", Some(t)) if meta.identifier.is_none() => {
                                meta.identifier = Some(t.to_owned())
                            }
                            ("meta", _) if m.attribute("name") == Some("cover") => {
                                cover_meta = m.attribute("content").map(str::to_owned)
                            }
                            _ => {}
                        }
                    }
                }
                "manifest" => {
                    for item in section.children().filter(|n| n.has_tag_name("item")) {
                        let (Some(id), Some(href)) = (item.attribute("id"), item.attribute("href")) else {
                            continue;
                        };
                        manifest.insert(
                            id.to_owned(),
                            ManifestItem {
                                id: id.to_owned(),
                                path: resolve_path(&opf_path, href),
                                media_type: item.attribute("media-type").unwrap_or("").to_owned(),
                                properties: item
                                    .attribute("properties")
                                    .unwrap_or("")
                                    .split_whitespace()
                                    .map(str::to_owned)
                                    .collect(),
                            },
                        );
                    }
                }
                "spine" => {
                    for r in section.children().filter(|n| n.has_tag_name("itemref")) {
                        if let Some(idref) = r.attribute("idref") {
                            itemrefs.push((idref.to_owned(), r.attribute("linear") != Some("no")));
                        }
                    }
                }
                _ => {}
            }
        }

        for (idref, linear) in itemrefs {
            if let Some(item) = manifest.get(&idref) {
                spine.push(SpineItem { id: idref, path: item.path.clone(), linear });
            }
        }
        if spine.is_empty() {
            return Err(Error::InvalidEpub("o livro não tem nenhum item na ordem de leitura".into()));
        }

        // Capa: EPUB3 (properties="cover-image"), EPUB2 (<meta name="cover">) ou palpite.
        let cover_id = manifest
            .values()
            .find(|i| i.properties.iter().any(|p| p == "cover-image"))
            .map(|i| i.id.clone())
            .or_else(|| cover_meta.filter(|id| manifest.contains_key(id)))
            .or_else(|| {
                manifest
                    .values()
                    .filter(|i| i.media_type.starts_with("image/"))
                    .find(|i| {
                        i.id.to_lowercase().contains("cover") || i.path.to_lowercase().contains("cover")
                    })
                    .map(|i| i.id.clone())
            });

        self.opf_path = opf_path;
        self.metadata = meta;
        self.manifest = manifest;
        self.spine = spine;
        self.cover_id = cover_id;
        Ok(())
    }

    /// Caminho da imagem de capa dentro do ZIP.
    pub fn cover_path(&self) -> Option<&str> {
        self.cover_id.as_ref().and_then(|id| self.manifest.get(id)).map(|i| i.path.as_str())
    }

    /// Resumo do livro (com a capa) para exibir na interface.
    pub fn info(&mut self) -> BookInfo {
        let cover = self.cover_path().map(str::to_owned).and_then(|p| self.read_bytes(&p).ok());
        BookInfo {
            title: if self.metadata.title.is_empty() {
                "(sem título)".to_owned()
            } else {
                self.metadata.title.clone()
            },
            authors: self.metadata.authors.clone(),
            language: self.metadata.language.clone(),
            publisher: self.metadata.publisher.clone(),
            chapters: self.spine.len(),
            cover,
        }
    }
}

/// Resolve `href` relativo ao arquivo `base_file`, devolvendo um caminho
/// normalizado dentro do ZIP (sem `..`, sem fragmento `#...` e sem `%20` etc.).
pub fn resolve_path(base_file: &str, href: &str) -> String {
    let href = href.split(['#', '?']).next().unwrap_or("");
    let decoded = percent_decode_str(href).decode_utf8_lossy().into_owned();
    let joined = if let Some(abs) = decoded.strip_prefix('/') {
        abs.to_owned()
    } else {
        match base_file.rsplit_once('/') {
            Some((dir, _)) if !dir.is_empty() => format!("{dir}/{decoded}"),
            _ => decoded,
        }
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in joined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

/// Decodifica texto de arquivos do EPUB (UTF-8, UTF-16 com BOM ou Windows-1252).
pub fn decode_text(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        let little = bytes[0] == 0xFF;
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| if little { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) })
            .collect();
        return String::from_utf16_lossy(&units);
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| cp1252(b)).collect(),
    }
}

fn cp1252(b: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
        '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    match b {
        0x80..=0x9F => HIGH[(b - 0x80) as usize],
        _ => b as char,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_relative_paths() {
        assert_eq!(resolve_path("OEBPS/content.opf", "text/ch1.xhtml"), "OEBPS/text/ch1.xhtml");
        assert_eq!(resolve_path("OEBPS/text/ch1.xhtml", "../images/a.png"), "OEBPS/images/a.png");
        assert_eq!(resolve_path("OEBPS/text/ch1.xhtml", "ch2.xhtml#nota1"), "OEBPS/text/ch2.xhtml");
        assert_eq!(resolve_path("content.opf", "cap%C3%ADtulo%201.xhtml"), "capítulo 1.xhtml");
        assert_eq!(resolve_path("OEBPS/a.xhtml", "/EPUB/b.xhtml"), "EPUB/b.xhtml");
    }

    #[test]
    fn decodes_text_encodings() {
        assert_eq!(decode_text(b"\xEF\xBB\xBFol\xC3\xA1"), "olá");
        assert_eq!(decode_text(b"ol\xE1"), "olá"); // Windows-1252 / Latin-1
        assert_eq!(decode_text(&[0xFF, 0xFE, b'o', 0, b'k', 0]), "ok");
    }
}
