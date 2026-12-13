//! Opções de conversão, compartilhadas entre a CLI, a GUI e os motores.

use serde::{Deserialize, Serialize};

/// Motor responsável por transformar o livro em PDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum EngineKind {
    /// Tipografia com Typst, 100% Rust, sem dependências externas.
    #[default]
    Typst,
    /// Renderiza o livro original (com o CSS dele) via Chrome/Edge/Chromium instalado.
    Chromium,
}

impl EngineKind {
    pub const ALL: [EngineKind; 2] = [EngineKind::Typst, EngineKind::Chromium];

    pub fn label(self) -> &'static str {
        match self {
            EngineKind::Typst => "Typst (Rust puro, tipografia de livro)",
            EngineKind::Chromium => "Chrome/Edge (fiel ao CSS do EPUB)",
        }
    }
}

/// Tamanhos de página disponíveis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PageSize {
    A4,
    #[default]
    A5,
    A6,
    Letter,
    Legal,
    /// 4,25 × 6,87 polegadas, formato de livro de bolso.
    Pocket,
}

impl PageSize {
    pub const ALL: [PageSize; 6] =
        [PageSize::A4, PageSize::A5, PageSize::A6, PageSize::Letter, PageSize::Legal, PageSize::Pocket];

    /// Largura × altura em milímetros.
    pub fn dimensions_mm(self) -> (f32, f32) {
        match self {
            PageSize::A4 => (210.0, 297.0),
            PageSize::A5 => (148.0, 210.0),
            PageSize::A6 => (105.0, 148.0),
            PageSize::Letter => (215.9, 279.4),
            PageSize::Legal => (215.9, 355.6),
            PageSize::Pocket => (108.0, 174.5),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PageSize::A4 => "A4 (210 × 297 mm)",
            PageSize::A5 => "A5 (148 × 210 mm)",
            PageSize::A6 => "A6 (105 × 148 mm)",
            PageSize::Letter => "Carta (8,5 × 11 pol)",
            PageSize::Legal => "Ofício (8,5 × 14 pol)",
            PageSize::Pocket => "Bolso (4,25 × 6,87 pol)",
        }
    }

    /// Nome usado na linha de comando.
    pub fn cli_name(self) -> &'static str {
        match self {
            PageSize::A4 => "a4",
            PageSize::A5 => "a5",
            PageSize::A6 => "a6",
            PageSize::Letter => "letter",
            PageSize::Legal => "legal",
            PageSize::Pocket => "pocket",
        }
    }

    pub fn from_cli_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.cli_name().eq_ignore_ascii_case(name))
    }
}

/// Como separar os parágrafos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ParagraphStyle {
    /// Recuo na primeira linha, sem espaço entre parágrafos (estilo livro).
    #[default]
    Indented,
    /// Sem recuo, com espaço entre parágrafos (estilo documento).
    Spaced,
}

/// Fonte embutida no executável (sempre disponível).
pub const BUILTIN_SERIF: &str = "Libertinus Serif";

/// Todas as opções ajustáveis da conversão.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConvertOptions {
    pub engine: EngineKind,
    pub page_size: PageSize,
    /// Margem em milímetros (as quatro bordas).
    pub margin_mm: f32,
    /// Família tipográfica do texto.
    pub font_family: String,
    pub font_size_pt: f32,
    /// Espaço entre linhas, em `em` (0,65 é o padrão de livros).
    pub leading_em: f32,
    pub justify: bool,
    pub hyphenate: bool,
    pub paragraph_style: ParagraphStyle,
    pub page_numbers: bool,
    /// Inclui a capa como primeira página.
    pub include_cover: bool,
    /// Gera um sumário (com números de página) a partir dos títulos do livro.
    pub generate_toc: bool,
    /// Respeita itálico, negrito, alinhamento etc. definidos no CSS do EPUB.
    pub use_book_styles: bool,
    /// Código de idioma (ex.: `pt-BR`). `None` usa o idioma declarado no EPUB.
    pub language: Option<String>,
    /// Procura fontes instaladas no sistema (necessário para fontes próprias e
    /// escritas como japonês, árabe etc.).
    pub use_system_fonts: bool,
}

impl Default for ConvertOptions {
    fn default() -> Self {
        Self {
            engine: EngineKind::Typst,
            page_size: PageSize::A5,
            margin_mm: 18.0,
            font_family: BUILTIN_SERIF.to_owned(),
            font_size_pt: 11.0,
            leading_em: 0.65,
            justify: true,
            hyphenate: true,
            paragraph_style: ParagraphStyle::Indented,
            page_numbers: true,
            include_cover: true,
            generate_toc: false,
            use_book_styles: true,
            language: None,
            use_system_fonts: true,
        }
    }
}

impl ConvertOptions {
    /// Largura útil do texto, em pontos tipográficos (1 pt = 1/72 pol).
    pub fn text_width_pt(&self) -> f32 {
        (self.page_size.dimensions_mm().0 - 2.0 * self.margin_mm) * MM_TO_PT
    }

    /// Altura útil do texto, em pontos.
    pub fn text_height_pt(&self) -> f32 {
        (self.page_size.dimensions_mm().1 - 2.0 * self.margin_mm) * MM_TO_PT
    }
}

pub const MM_TO_PT: f32 = 72.0 / 25.4;

/// Idiomas oferecidos na interface: (código, nome).
pub const LANGUAGES: &[(&str, &str)] = &[
    ("pt-BR", "Português (Brasil)"),
    ("pt-PT", "Português (Portugal)"),
    ("en-US", "English"),
    ("es", "Español"),
    ("fr", "Français"),
    ("de", "Deutsch"),
    ("it", "Italiano"),
];
