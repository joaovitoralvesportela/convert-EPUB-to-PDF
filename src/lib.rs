//! # epub2pdf
//!
//! Conversor de EPUB para PDF escrito em Rust.
//!
//! Fluxo: `epub` (ZIP + OPF) → `html` (XHTML + CSS → modelo intermediário) →
//! um *motor* (`engine`) que gera o PDF. O motor padrão usa o Typst como
//! biblioteca; há também um motor opcional que usa o Chrome/Edge instalado.
//!
//! ```no_run
//! use epub2pdf::{convert_file, ConvertOptions};
//!
//! let report = convert_file(
//!     "livro.epub".as_ref(),
//!     "livro.pdf".as_ref(),
//!     &ConvertOptions::default(),
//!     |p| println!("{:>3.0}% {}", p.fraction * 100.0, p.message),
//! )
//! .unwrap();
//! println!("{} páginas", report.pages.unwrap_or(0));
//! ```

pub mod css;
pub mod engine;
pub mod epub;
pub mod error;
pub mod html;
pub mod model;
pub mod options;

use std::path::{Path, PathBuf};
use std::time::Duration;

pub use epub::{BookInfo, Epub};
pub use error::{Error, Result};
pub use options::{ConvertOptions, EngineKind, PageSize, ParagraphStyle};

use engine::Converter;
use engine::chrome::ChromeEngine;
use engine::typst_engine::TypstEngine;

/// Andamento da conversão: `fraction` vai de 0,0 a 1,0.
#[derive(Debug, Clone)]
pub struct Progress {
    pub fraction: f32,
    pub message: String,
}

/// Resultado de uma conversão bem-sucedida.
#[derive(Debug, Clone)]
pub struct ConvertReport {
    pub output: PathBuf,
    /// Número de páginas (quando o motor informa).
    pub pages: Option<usize>,
    pub bytes: u64,
    /// Avisos não fatais (imagens ausentes, fontes não encontradas…).
    pub warnings: Vec<String>,
    pub elapsed: Duration,
}

/// Converte `input` (.epub) em `output` (.pdf).
pub fn convert_file(
    input: &Path,
    output: &Path,
    opts: &ConvertOptions,
    mut progress: impl FnMut(Progress),
) -> Result<ConvertReport> {
    progress(Progress { fraction: 0.01, message: "Abrindo o EPUB…".into() });
    let mut epub = Epub::open(input)?;
    let engine: Box<dyn Converter> = match opts.engine {
        EngineKind::Typst => Box::new(TypstEngine),
        EngineKind::Chromium => Box::new(ChromeEngine),
    };
    let report = engine.convert(&mut epub, opts, output, &mut progress)?;
    progress(Progress { fraction: 1.0, message: "Concluído".into() });
    Ok(report)
}

/// Caminho de saída padrão: o mesmo nome do EPUB, com extensão `.pdf`.
pub fn default_output_path(input: &Path) -> PathBuf {
    input.with_extension("pdf")
}

/// Inicia uma thread com pilha grande. A composição do Typst e a leitura de
/// HTML muito aninhado usam recursão e estouram os 2 MB padrão das threads.
pub fn spawn_worker<F, T>(f: F) -> std::io::Result<std::thread::JoinHandle<T>>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    std::thread::Builder::new().name("epub2pdf-worker".into()).stack_size(64 * 1024 * 1024).spawn(f)
}
