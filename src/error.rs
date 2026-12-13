//! Tipos de erro da biblioteca.

use thiserror::Error;

/// Erros possíveis durante a leitura do EPUB e a geração do PDF.
#[derive(Debug, Error)]
pub enum Error {
    #[error("erro de leitura/escrita: {0}")]
    Io(#[from] std::io::Error),

    #[error("não foi possível abrir «{path}»: {source}")]
    OpenFile {
        path: String,
        #[source]
        source: std::io::Error,
    },

    #[error("o arquivo não é um ZIP/EPUB válido: {0}")]
    Zip(#[from] zip::result::ZipError),

    #[error("EPUB inválido: {0}")]
    InvalidEpub(String),

    #[error("XML inválido em «{file}»: {source}")]
    Xml {
        file: String,
        #[source]
        source: roxmltree::Error,
    },

    #[error("falha ao compor o PDF:\n{0}")]
    Typst(String),

    #[error("{0}")]
    Engine(String),
}

pub type Result<T> = std::result::Result<T, Error>;
