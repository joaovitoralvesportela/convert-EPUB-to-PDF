//! Motor Typst: monta o "mundo" virtual (código + imagens + fontes), compila e
//! exporta o PDF. Se o Typst recusar uma imagem ou tabela, tenta de novo sem ela.

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Instant;

use typst::diag::{FileError, FileResult, Severity, SourceDiagnostic};
use typst::foundations::{Bytes, Datetime, Duration};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World, WorldExt};
use typst_kit::fonts::FontStore;
use typst_layout::PagedDocument;
use typst_pdf::PdfOptions;

use super::Converter;
use super::typst_markup::{EmitConfig, to_typst};
use crate::epub::Epub;
use crate::error::{Error, Result};
use crate::html;
use crate::model::Book;
use crate::options::ConvertOptions;
use crate::{ConvertReport, Progress};

static LIBRARY: OnceLock<LazyHash<Library>> = OnceLock::new();
static FONTS_EMBEDDED: OnceLock<FontStore> = OnceLock::new();
static FONTS_SYSTEM: OnceLock<FontStore> = OnceLock::new();

fn library() -> &'static LazyHash<Library> {
    LIBRARY.get_or_init(|| LazyHash::new(Library::default()))
}

/// Fontes disponíveis (as embutidas e, opcionalmente, as do sistema).
/// A busca é feita uma única vez por processo.
pub fn font_store(system: bool) -> &'static FontStore {
    let cell = if system { &FONTS_SYSTEM } else { &FONTS_EMBEDDED };
    cell.get_or_init(|| {
        let mut store = FontStore::new();
        store.extend(typst_kit::fonts::embedded());
        if system {
            store.extend(typst_kit::fonts::system());
        }
        store
    })
}

/// Nomes de todas as famílias tipográficas disponíveis, em ordem alfabética.
pub fn font_families(system: bool) -> Vec<String> {
    let mut names: Vec<String> =
        font_store(system).book().families().map(|(name, _)| name.to_owned()).collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names
}

fn vfile(path: &str) -> FileId {
    RootedPath::new(VirtualRoot::Project, VirtualPath::new(path).expect("caminho virtual válido")).intern()
}

/// O "mundo" do Typst: um arquivo-fonte, as imagens do livro e as fontes.
struct BookWorld {
    main: FileId,
    source: Source,
    files: HashMap<FileId, Bytes>,
    fonts: &'static FontStore,
}

impl BookWorld {
    fn new(book: &Book, markup: String, system_fonts: bool) -> Self {
        let main = vfile("/main.typ");
        let files = book
            .images
            .iter()
            .enumerate()
            .map(|(id, img)| (vfile(&img.vpath(id)), Bytes::new(img.bytes.clone())))
            .collect();
        Self { main, source: Source::new(main, markup), files, fonts: font_store(system_fonts) }
    }
}

impl World for BookWorld {
    fn library(&self) -> &LazyHash<Library> {
        library()
    }

    fn book(&self) -> &LazyHash<FontBook> {
        self.fonts.book()
    }

    fn main(&self) -> FileId {
        self.main
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main {
            Ok(self.source.clone())
        } else {
            Err(FileError::NotFound(id.get().vpath().get_with_slash().into()))
        }
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        self.files
            .get(&id)
            .cloned()
            .ok_or_else(|| FileError::NotFound(id.get().vpath().get_with_slash().into()))
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.fonts.font(index)
    }

    fn today(&self, _offset: Option<Duration>) -> Option<Datetime> {
        None
    }
}

struct Failure {
    message: String,
    /// Imagens citadas nos erros (caminhos virtuais).
    bad_images: Vec<String>,
}

fn describe_failure(world: &BookWorld, errors: &[SourceDiagnostic]) -> Failure {
    let text = world.source.text();
    let mut lines = Vec::new();
    let mut bad_images = Vec::new();
    for d in errors.iter().filter(|d| d.severity == Severity::Error) {
        let range = world.range(d.span);
        let snippet = range.as_ref().and_then(|r| text.get(r.clone()));
        if let Some(mut rest) = snippet {
            while let Some(p) = rest.find("\"/img/") {
                let after = &rest[p + 1..];
                match after.find('"') {
                    Some(end) => {
                        bad_images.push(after[..end].to_owned());
                        rest = &after[end..];
                    }
                    None => break,
                }
            }
        }
        let place = range
            .map(|r| {
                format!(
                    " (linha {} do documento Typst)",
                    text[..r.start.min(text.len())].matches('\n').count() + 1
                )
            })
            .unwrap_or_default();
        let mut line = format!("• {}{place}", d.message);
        for hint in &d.hints {
            line.push_str(&format!("\n    dica: {}", hint.v));
        }
        lines.push(line);
        if lines.len() >= 8 {
            break;
        }
    }
    if lines.is_empty() {
        lines.push("• erro desconhecido na composição".to_owned());
    }
    Failure { message: lines.join("\n"), bad_images }
}

struct Rendered {
    pdf: Vec<u8>,
    pages: usize,
    warnings: Vec<String>,
}

fn compile_once(world: &BookWorld) -> std::result::Result<Rendered, Failure> {
    let warned = typst::compile::<PagedDocument>(world);
    let mut warnings: Vec<String> = Vec::new();
    for w in warned.warnings.iter() {
        let m = w.message.to_string();
        if !warnings.contains(&m) {
            warnings.push(m);
        }
    }
    warnings.truncate(10);
    match warned.output {
        Ok(doc) => match typst_pdf::pdf(&doc, &PdfOptions::default()) {
            Ok(pdf) => Ok(Rendered { pdf, pages: doc.pages().len(), warnings }),
            Err(errors) => Err(describe_failure(world, &errors)),
        },
        Err(errors) => Err(describe_failure(world, &errors)),
    }
}

/// Gera o PDF do livro. Se o Typst recusar algo, tenta de novo sem o item
/// problemático: primeiro as imagens que não decodificam, depois as tabelas e,
/// por último, os links internos.
fn render_pdf(book: &Book, opts: &ConvertOptions) -> Result<Rendered> {
    let mut cfg = EmitConfig::default();
    let mut notes: Vec<String> = Vec::new();
    for _attempt in 0..8 {
        let markup = to_typst(book, opts, &cfg);
        let world = BookWorld::new(book, markup, opts.use_system_fonts);
        match compile_once(&world) {
            Ok(mut done) => {
                notes.append(&mut done.warnings);
                done.warnings = notes;
                return Ok(done);
            }
            Err(failure) => {
                let fresh: Vec<String> = failure
                    .bad_images
                    .iter()
                    .filter(|p| cfg.skip_images.insert((*p).clone()))
                    .cloned()
                    .collect();
                if !fresh.is_empty() {
                    for p in fresh {
                        notes.push(format!("imagem ignorada (não pôde ser decodificada): {p}"));
                    }
                } else if !cfg.flatten_tables {
                    cfg.flatten_tables = true;
                    notes.push("as tabelas foram simplificadas porque não puderam ser compostas".to_owned());
                } else if !cfg.no_internal_links {
                    cfg.no_internal_links = true;
                    notes.push(
                        "os links internos foram desativados porque não puderam ser compostos".to_owned(),
                    );
                } else {
                    return Err(Error::Typst(failure.message));
                }
            }
        }
    }
    Err(Error::Typst("não foi possível compor o livro após várias tentativas".to_owned()))
}

/// Converte usando o Typst (100% Rust).
pub struct TypstEngine;

impl Converter for TypstEngine {
    fn name(&self) -> &'static str {
        "Typst"
    }

    fn convert(
        &self,
        epub: &mut Epub,
        opts: &ConvertOptions,
        output: &Path,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<ConvertReport> {
        let started = Instant::now();
        let book = html::build_book(epub, opts, progress)?;

        progress(Progress {
            fraction: 0.62,
            message: "Compondo as páginas (pode levar alguns segundos)…".into(),
        });
        let rendered = render_pdf(&book, opts)?;

        progress(Progress { fraction: 0.97, message: "Gravando o PDF…".into() });
        if let Some(dir) = output.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(output, &rendered.pdf)?;

        let mut warnings = book.warnings;
        warnings.extend(rendered.warnings);
        Ok(ConvertReport {
            output: output.to_path_buf(),
            pages: Some(rendered.pages),
            bytes: rendered.pdf.len() as u64,
            warnings,
            elapsed: started.elapsed(),
        })
    }
}
