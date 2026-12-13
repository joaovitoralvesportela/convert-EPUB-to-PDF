//! Modelo intermediário (IR) do livro: independente do EPUB e do motor de PDF.
//!
//! O XHTML é traduzido para estes tipos (`html.rs`) e cada motor os consome.

use crate::epub::{Metadata, decode_text};

pub type ImageId = usize;

/// Posição do texto em relação à linha de base.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Script {
    #[default]
    Normal,
    Super,
    Sub,
}

/// Alinhamento do parágrafo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
    Justify,
}

/// Estilo de um trecho de texto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub mono: bool,
    pub small_caps: bool,
    pub script: Script,
    /// Tamanho relativo ao texto do corpo, em porcentagem.
    pub size_pct: u16,
}

impl Default for RunStyle {
    fn default() -> Self {
        Self {
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            mono: false,
            small_caps: false,
            script: Script::Normal,
            size_pct: 100,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// Endereço externo (`https://`, `mailto:`…).
    External(String),
    /// Âncora interna no formato `caminho/no/zip.xhtml#id` (ou só o caminho).
    Internal(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Inline {
    Text(String, RunStyle),
    LineBreak,
    Image {
        id: ImageId,
        alt: String,
        width_pct: Option<f32>,
    },
    /// Destino de links internos.
    Anchor(String),
    Link {
        target: LinkTarget,
        content: Vec<Inline>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ListNumbering {
    #[default]
    Decimal,
    LowerAlpha,
    UpperAlpha,
    LowerRoman,
    UpperRoman,
}

impl ListNumbering {
    /// Padrão de numeração aceito pelo Typst.
    pub fn typst_pattern(self) -> &'static str {
        match self {
            ListNumbering::Decimal => "1.",
            ListNumbering::LowerAlpha => "a.",
            ListNumbering::UpperAlpha => "A.",
            ListNumbering::LowerRoman => "i.",
            ListNumbering::UpperRoman => "I.",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Paragraph {
    pub content: Vec<Inline>,
    pub align: Option<Align>,
    /// `text-indent: 0` no CSS (ex.: primeiro parágrafo após um título).
    pub no_indent: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    pub blocks: Vec<Block>,
    pub colspan: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Paragraph(Paragraph),
    Heading {
        level: u8,
        content: Vec<Inline>,
        align: Option<Align>,
    },
    Image {
        id: ImageId,
        alt: String,
        width_pct: Option<f32>,
    },
    Quote(Vec<Block>),
    List {
        ordered: bool,
        start: Option<u32>,
        numbering: ListNumbering,
        items: Vec<Vec<Block>>,
    },
    Code(String),
    Table(Vec<Vec<Cell>>),
    Rule,
    /// Quebra de página (`page-break-before: always`).
    PageBreak,
    /// Âncora sem conteúdo visível.
    Anchor(String),
}

/// Um arquivo da ordem de leitura convertido para blocos.
#[derive(Debug, Clone)]
pub struct Chapter {
    /// Caminho do arquivo dentro do ZIP (usado como destino de links).
    pub path: String,
    pub blocks: Vec<Block>,
    pub page_break_before: bool,
}

impl Chapter {
    /// Se o capítulo é só uma imagem (capa, ilustração de página inteira).
    pub fn sole_image(&self) -> Option<ImageId> {
        let mut found = None;
        for block in &self.blocks {
            match block {
                Block::Anchor(_) => {}
                Block::Image { id, .. } if found.is_none() => found = Some(*id),
                _ => return None,
            }
        }
        found
    }

    /// Percorre todas as imagens usadas no capítulo.
    pub fn uses_image(&self, wanted: ImageId) -> bool {
        fn in_blocks(blocks: &[Block], wanted: ImageId) -> bool {
            blocks.iter().any(|b| match b {
                Block::Image { id, .. } => *id == wanted,
                Block::Paragraph(p) => in_inlines(&p.content, wanted),
                Block::Heading { content, .. } => in_inlines(content, wanted),
                Block::Quote(inner) => in_blocks(inner, wanted),
                Block::List { items, .. } => items.iter().any(|i| in_blocks(i, wanted)),
                Block::Table(rows) => rows.iter().flatten().any(|c| in_blocks(&c.blocks, wanted)),
                _ => false,
            })
        }
        fn in_inlines(inlines: &[Inline], wanted: ImageId) -> bool {
            inlines.iter().any(|i| match i {
                Inline::Image { id, .. } => *id == wanted,
                Inline::Link { content, .. } => in_inlines(content, wanted),
                _ => false,
            })
        }
        in_blocks(&self.blocks, wanted)
    }
}

// ── Imagens ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Gif,
    Webp,
    Svg,
}

impl ImageFormat {
    pub fn ext(self) -> &'static str {
        match self {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpg",
            ImageFormat::Gif => "gif",
            ImageFormat::Webp => "webp",
            ImageFormat::Svg => "svg",
        }
    }

    /// Identifica o formato pelos primeiros bytes (e não pela extensão, que
    /// nos EPUBs às vezes está errada).
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(Self::Jpeg)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some(Self::Gif)
        } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            Some(Self::Webp)
        } else {
            let head = &bytes[..bytes.len().min(4096)];
            let text = decode_text(head);
            let t = text.trim_start();
            if (t.starts_with("<?xml") || t.starts_with("<svg") || t.starts_with("<!")) && t.contains("<svg")
            {
                Some(Self::Svg)
            } else {
                None
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct ImageData {
    pub bytes: Vec<u8>,
    pub format: ImageFormat,
    /// Dimensões em pixels (ou unidades de usuário, no caso de SVG).
    pub width: u32,
    pub height: u32,
}

impl ImageData {
    /// Lê dimensões e formato. Devolve `None` para formatos não suportados.
    pub fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        let format = ImageFormat::sniff(&bytes)?;
        let (width, height) = match format {
            ImageFormat::Svg => svg_size(&bytes).unwrap_or((600, 800)),
            _ => {
                let s = imagesize::blob_size(&bytes).ok()?;
                (s.width as u32, s.height as u32)
            }
        };
        (width > 0 && height > 0).then_some(Self { bytes, format, width, height })
    }

    /// Caminho virtual usado no arquivo Typst.
    pub fn vpath(&self, id: ImageId) -> String {
        format!("/img/{id}.{}", self.format.ext())
    }
}

fn svg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let text = decode_text(bytes);
    let doc = roxmltree::Document::parse_with_options(
        &text,
        roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() },
    )
    .ok()?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        return None;
    }
    let len = |name: &str| root.attribute(name).and_then(parse_css_length);
    if let (Some(w), Some(h)) = (len("width"), len("height")) {
        return Some((w.round().max(1.0) as u32, h.round().max(1.0) as u32));
    }
    let vb: Vec<f32> = root
        .attribute("viewBox")?
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .collect();
    (vb.len() == 4).then(|| (vb[2].round().max(1.0) as u32, vb[3].round().max(1.0) as u32))
}

/// Converte "12px", "3in", "20mm"… em pixels CSS (96 dpi). Porcentagens → `None`.
fn parse_css_length(s: &str) -> Option<f32> {
    let s = s.trim();
    if s.ends_with('%') {
        return None;
    }
    let split = s.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).unwrap_or(s.len());
    let value: f32 = s[..split].parse().ok()?;
    let factor = match s[split..].trim() {
        "" | "px" => 1.0,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        "mm" => 96.0 / 25.4,
        "cm" => 96.0 / 2.54,
        "in" => 96.0,
        _ => return None,
    };
    Some(value * factor)
}

/// O livro completo já convertido para o modelo intermediário.
#[derive(Debug, Clone)]
pub struct Book {
    pub metadata: Metadata,
    pub chapters: Vec<Chapter>,
    pub images: Vec<ImageData>,
    /// Imagem de capa a inserir antes do primeiro capítulo (quando o livro não
    /// tem uma página de capa própria na ordem de leitura).
    pub cover: Option<ImageId>,
    /// Avisos não fatais encontrados na conversão (imagens ausentes etc.).
    pub warnings: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_formats() {
        assert_eq!(ImageFormat::sniff(b"\x89PNG\r\n\x1a\n...."), Some(ImageFormat::Png));
        assert_eq!(ImageFormat::sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(ImageFormat::Jpeg));
        assert_eq!(ImageFormat::sniff(b"<?xml version='1.0'?><svg xmlns='x'/>"), Some(ImageFormat::Svg));
        assert_eq!(ImageFormat::sniff(b"not an image"), None);
    }

    #[test]
    fn svg_dimensions() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 300 450"></svg>"#;
        assert_eq!(svg_size(svg), Some((300, 450)));
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="2in" height="1in"></svg>"#;
        assert_eq!(svg_size(svg), Some((192, 96)));
    }
}
