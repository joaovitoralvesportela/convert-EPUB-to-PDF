//! Testes de integração: montam um EPUB a partir de `tests/fixtures/sample_book`
//! (com tabelas, listas, código, imagens boas e ruins, links internos…) e
//! conferem o modelo intermediário e o PDF final.

use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use epub2pdf::model::{Block, Chapter, Inline};
use epub2pdf::options::PageSize;
use epub2pdf::{ConvertOptions, Epub, convert_file, html};
use zip::CompressionMethod;
use zip::write::{SimpleFileOptions, ZipWriter};

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample_book")
}

fn collect_files(dir: &Path, base: &Path, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).expect("ler pasta de fixtures") {
        let path = entry.expect("entrada").path();
        if path.is_dir() {
            collect_files(&path, base, out);
        } else {
            let rel = path.strip_prefix(base).expect("prefixo").to_string_lossy().replace('\\', "/");
            out.push(rel);
        }
    }
}

/// Empacota a pasta de fixtures como EPUB (o `mimetype` vai primeiro e sem compressão).
fn sample_epub() -> Vec<u8> {
    let base = fixture_dir();
    let mut files = Vec::new();
    collect_files(&base, &base, &mut files);
    files.sort();
    files.retain(|f| f != "mimetype");

    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.start_file("mimetype", stored).unwrap();
    zip.write_all(&std::fs::read(base.join("mimetype")).unwrap()).unwrap();
    for name in files {
        zip.start_file(&name, SimpleFileOptions::default()).unwrap();
        zip.write_all(&std::fs::read(base.join(&name)).unwrap()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn test_options() -> ConvertOptions {
    ConvertOptions { use_system_fonts: false, ..ConvertOptions::default() }
}

fn inline_text(inlines: &[Inline], out: &mut String) {
    for i in inlines {
        match i {
            Inline::Text(t, _) => out.push_str(t),
            Inline::Link { content, .. } => inline_text(content, out),
            Inline::LineBreak => out.push('\n'),
            _ => {}
        }
    }
}

fn block_text(blocks: &[Block], out: &mut String) {
    for b in blocks {
        match b {
            Block::Paragraph(p) => inline_text(&p.content, out),
            Block::Heading { content, .. } => inline_text(content, out),
            Block::Quote(inner) => block_text(inner, out),
            Block::List { items, .. } => items.iter().for_each(|i| block_text(i, out)),
            Block::Table(rows) => rows.iter().flatten().for_each(|c| block_text(&c.blocks, out)),
            Block::Code(c) => out.push_str(c),
            _ => {}
        }
        out.push('\n');
    }
}

fn chapter_text(ch: &Chapter) -> String {
    let mut s = String::new();
    block_text(&ch.blocks, &mut s);
    s
}

#[test]
fn reads_package_metadata() {
    let epub = Epub::from_bytes(sample_epub()).expect("abrir EPUB de teste");
    assert_eq!(epub.metadata.title, "Livro de Teste");
    assert_eq!(epub.metadata.authors, ["Autora Exemplo", "Segundo Autor"]);
    assert_eq!(epub.metadata.language.as_deref(), Some("pt-BR"));
    assert_eq!(epub.spine.len(), 4);
    assert!(epub.cover_path().is_some_and(|p| p.ends_with("images/cover.png")));
}

#[test]
fn rejects_files_that_are_not_epubs() {
    assert!(Epub::from_bytes(b"isto nao e um zip".to_vec()).is_err());

    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("qualquer.txt", SimpleFileOptions::default()).unwrap();
    zip.write_all(b"oi").unwrap();
    let bytes = zip.finish().unwrap().into_inner();
    let err = Epub::from_bytes(bytes).err().expect("ZIP sem container.xml deve falhar");
    assert!(err.to_string().contains("container.xml"), "{err}");
}

#[test]
fn builds_the_intermediate_model() {
    let mut epub = Epub::from_bytes(sample_epub()).unwrap();
    let book = html::build_book(&mut epub, &test_options(), &mut |_| {}).unwrap();
    assert_eq!(book.chapters.len(), 4);

    // A capa é uma página só com imagem (um <svg> com <image>).
    assert!(book.chapters[0].sole_image().is_some());

    let ch1 = chapter_text(&book.chapters[1]);
    assert!(ch1.contains("Capítulo\u{a0}1 — O começo"), "entidades HTML: {ch1}");
    assert!(ch1.contains("negrito por classe"));
    assert!(ch1.contains("* _ # $ @ <tag> [colchetes]"), "caracteres especiais preservados");
    assert!(!ch1.contains("oculto"), "texto com display:none não pode aparecer");
    assert!(ch1.contains("Fim do capítulo"), "<a/> auto-fechado não pode engolir o resto");

    // O primeiro parágrafo tem `text-indent: 0` e há um título centralizado.
    let blocks = &book.chapters[1].blocks;
    assert!(matches!(blocks.first(), Some(Block::Heading { level: 1, align: Some(_), .. })));
    assert!(blocks.iter().any(|b| matches!(b, Block::Paragraph(p) if p.no_indent)));

    let ch2 = &book.chapters[2].blocks;
    assert!(
        ch2.iter().any(|b| matches!(b, Block::Table(rows) if rows.len() == 3 && rows[2][0].colspan == 2))
    );
    assert!(ch2.iter().any(|b| matches!(b, Block::Code(c) if c.contains("println!"))));
    assert!(ch2.iter().any(|b| matches!(b, Block::Quote(_))));
    assert!(ch2.iter().any(|b| matches!(b, Block::List { ordered: true, start: Some(3), .. })));
    assert!(ch2.iter().any(|b| matches!(b, Block::List { items, .. } if items.iter().any(|i| i.iter().any(|b| matches!(b, Block::List { .. }))))), "lista aninhada");

    // Imagens ausentes ou em formato não suportado viram avisos, não erros.
    let warnings = book.warnings.join("\n");
    assert!(warnings.contains("missing.png"), "{warnings}");
    assert!(warnings.contains("unsupported.bmp"), "{warnings}");
}

#[test]
fn converts_to_a_valid_pdf() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("livro.epub");
    let output = dir.path().join("livro.pdf");
    std::fs::write(&input, sample_epub()).unwrap();

    let mut last = 0.0f32;
    let report = convert_file(&input, &output, &test_options(), |p| {
        assert!(p.fraction >= last - 1e-6, "o progresso não pode andar para trás");
        last = p.fraction;
    })
    .expect("conversão");
    assert!((last - 1.0).abs() < 1e-6);

    let pdf = std::fs::read(&output).unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
    assert!(pdf.windows(5).rev().take(64).any(|w| w == b"%%EOF"), "PDF truncado");
    assert_eq!(pdf.len() as u64, report.bytes);
    assert!(report.pages.unwrap() >= 5, "páginas: {:?}", report.pages);

    // A imagem corrompida deve ser descartada com aviso, sem derrubar a conversão.
    let warnings = report.warnings.join("\n");
    assert!(warnings.contains("não pôde ser decodificada"), "{warnings}");
}

#[test]
fn options_change_the_result() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("livro.epub");
    std::fs::write(&input, sample_epub()).unwrap();

    let pages = |opts: &ConvertOptions| {
        let out = dir.path().join("saida.pdf");
        convert_file(&input, &out, opts, |_| {}).unwrap().pages.unwrap()
    };
    let a5 = pages(&test_options());
    let a4 = pages(&ConvertOptions { page_size: PageSize::A4, ..test_options() });
    let big_font = pages(&ConvertOptions { font_size_pt: 16.0, ..test_options() });
    assert!(a4 < a5, "A4 ({a4}) deve ter menos páginas que A5 ({a5})");
    assert!(big_font > a5, "fonte maior ({big_font}) deve ter mais páginas ({a5})");

    // Opções extras não podem quebrar a composição.
    let extras = ConvertOptions {
        generate_toc: true,
        include_cover: false,
        use_book_styles: false,
        justify: false,
        hyphenate: false,
        page_numbers: false,
        language: Some("en-US".into()),
        font_family: "Fonte Que Nao Existe".into(),
        ..test_options()
    };
    assert!(pages(&extras) > 0);
}
