//! Interface de linha de comando: `epub2pdf-cli livro.epub -o livro.pdf`.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use epub2pdf::options::{LANGUAGES, ParagraphStyle};
use epub2pdf::{ConvertOptions, EngineKind, Epub, PageSize, convert_file, default_output_path};

/// Converte arquivos EPUB em PDF.
#[derive(Parser, Debug)]
#[command(name = "epub2pdf-cli", version, about)]
struct Args {
    /// Arquivo .epub de entrada.
    input: PathBuf,

    /// PDF de saída (padrão: mesmo nome do EPUB).
    #[arg(short, long)]
    output: Option<PathBuf>,

    /// Mostra título, autor e idioma do livro e sai.
    #[arg(long)]
    info: bool,

    /// Motor de conversão: `typst` (padrão) ou `chrome`.
    #[arg(long, default_value = "typst")]
    engine: String,

    /// Tamanho da página: a4, a5, a6, letter, legal ou pocket.
    #[arg(long, default_value = "a5")]
    paper: String,

    /// Margem em milímetros.
    #[arg(long)]
    margin: Option<f32>,

    /// Família da fonte (ex.: "Georgia").
    #[arg(long)]
    font: Option<String>,

    /// Tamanho da fonte em pontos.
    #[arg(long)]
    font_size: Option<f32>,

    /// Espaço entre linhas em em (padrão 0,65).
    #[arg(long)]
    leading: Option<f32>,

    /// Idioma do texto (ex.: pt-BR). Padrão: o do EPUB.
    #[arg(long)]
    lang: Option<String>,

    /// Texto alinhado à esquerda, sem justificar.
    #[arg(long)]
    no_justify: bool,

    /// Desativa a hifenização.
    #[arg(long)]
    no_hyphenate: bool,

    /// Sem números de página.
    #[arg(long)]
    no_page_numbers: bool,

    /// Não inclui a capa.
    #[arg(long)]
    no_cover: bool,

    /// Gera um sumário com números de página.
    #[arg(long)]
    toc: bool,

    /// Parágrafos separados por espaço, em vez de recuo na primeira linha.
    #[arg(long)]
    spaced: bool,

    /// Ignora o CSS do livro (itálico, alinhamento etc.).
    #[arg(long)]
    no_book_styles: bool,

    /// Não procura fontes instaladas no sistema.
    #[arg(long)]
    no_system_fonts: bool,

    /// Não mostra o andamento.
    #[arg(short, long)]
    quiet: bool,
}

fn main() -> ExitCode {
    let args = Args::parse();
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("erro: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Args) -> Result<(), String> {
    if args.info {
        let mut epub = Epub::open(&args.input).map_err(|e| e.to_string())?;
        let info = epub.info();
        println!("Título:   {}", info.title);
        println!("Autor(es): {}", info.authors.join(", "));
        println!("Idioma:   {}", info.language.as_deref().unwrap_or("(não informado)"));
        println!("Editora:  {}", info.publisher.as_deref().unwrap_or("(não informada)"));
        println!("Arquivos na ordem de leitura: {}", info.chapters);
        println!("Capa:     {}", if info.cover.is_some() { "sim" } else { "não" });
        return Ok(());
    }

    let mut opts = ConvertOptions::default();
    opts.engine = match args.engine.to_ascii_lowercase().as_str() {
        "typst" => EngineKind::Typst,
        "chrome" | "chromium" | "edge" => EngineKind::Chromium,
        other => return Err(format!("motor desconhecido: «{other}» (use typst ou chrome)")),
    };
    opts.page_size = PageSize::from_cli_name(&args.paper).ok_or_else(|| {
        format!("tamanho de página desconhecido: «{}» (use a4, a5, a6, letter, legal ou pocket)", args.paper)
    })?;
    if let Some(m) = args.margin {
        opts.margin_mm = m.clamp(0.0, 60.0);
    }
    if let Some(f) = args.font {
        opts.font_family = f;
    }
    if let Some(s) = args.font_size {
        opts.font_size_pt = s.clamp(6.0, 40.0);
    }
    if let Some(l) = args.leading {
        opts.leading_em = l.clamp(0.2, 2.0);
    }
    if let Some(lang) = args.lang {
        if !LANGUAGES.iter().any(|(c, _)| c.eq_ignore_ascii_case(&lang)) {
            eprintln!("aviso: idioma «{lang}» fora da lista habitual; a hifenização pode não funcionar.");
        }
        opts.language = Some(lang);
    }
    opts.justify = !args.no_justify;
    opts.hyphenate = !args.no_hyphenate;
    opts.page_numbers = !args.no_page_numbers;
    opts.include_cover = !args.no_cover;
    opts.generate_toc = args.toc;
    opts.use_book_styles = !args.no_book_styles;
    opts.use_system_fonts = !args.no_system_fonts;
    if args.spaced {
        opts.paragraph_style = ParagraphStyle::Spaced;
    }

    let output = args.output.unwrap_or_else(|| default_output_path(&args.input));
    let quiet = args.quiet;
    let mut last = String::new();
    let report = convert_file(&args.input, &output, &opts, |p| {
        if !quiet && p.message != last {
            eprint!("\r\x1b[2K[{:>3.0}%] {}", p.fraction * 100.0, p.message);
            let _ = std::io::stderr().flush();
            last = p.message;
        }
    })
    .map_err(|e| {
        eprintln!();
        e.to_string()
    })?;
    if !quiet {
        eprintln!();
    }

    for w in &report.warnings {
        eprintln!("aviso: {w}");
    }
    println!(
        "PDF gerado: {} ({} páginas, {:.1} MB, {:.1} s)",
        report.output.display(),
        report.pages.map_or("?".to_owned(), |p| p.to_string()),
        report.bytes as f64 / 1_048_576.0,
        report.elapsed.as_secs_f32()
    );
    Ok(())
}
