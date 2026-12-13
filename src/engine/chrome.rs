//! Motor Chrome/Edge: monta um único HTML com o conteúdo original do livro
//! (com o CSS dele) e pede ao navegador instalado que o imprima em PDF.
//!
//! É a opção mais fiel ao visual do EPUB, mas depende de um navegador baseado
//! em Chromium instalado. O navegador roda em modo *headless* e é controlado
//! pelo protocolo DevTools (`cdp.rs`), o que dá controle total sobre a
//! impressão (tamanho de página, sem cabeçalho/rodapé, tempo limite).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ego_tree::NodeRef;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use scraper::{Html, Node};

use base64::Engine as _;
use serde_json::json;

use super::Converter;
use super::cdp::Cdp;
use crate::epub::{Epub, resolve_path};
use crate::error::{Error, Result};
use crate::html::prepare_xhtml;
use crate::options::ConvertOptions;
use crate::{ConvertReport, Progress};

const PATH_SET: &AsciiSet = &NON_ALPHANUMERIC.remove(b'/').remove(b'-').remove(b'_').remove(b'.');

const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track",
    "wbr",
];

/// Procura um navegador baseado em Chromium: Chrome, Edge, Chromium ou Brave.
/// A variável de ambiente `EPUB2PDF_BROWSER` tem prioridade.
pub fn find_browser() -> Option<PathBuf> {
    if let Some(custom) = std::env::var_os("EPUB2PDF_BROWSER") {
        let p = PathBuf::from(custom);
        if p.is_file() {
            return Some(p);
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        for var in ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"] {
            if let Some(base) = std::env::var_os(var) {
                let base = PathBuf::from(base);
                for rel in [
                    r"Google\Chrome\Application\chrome.exe",
                    r"Microsoft\Edge\Application\msedge.exe",
                    r"BraveSoftware\Brave-Browser\Application\brave.exe",
                    r"Chromium\Application\chrome.exe",
                ] {
                    candidates.push(base.join(rel));
                }
            }
        }
    }
    if cfg!(target_os = "macos") {
        for app in ["Google Chrome", "Microsoft Edge", "Chromium", "Brave Browser"] {
            candidates.push(PathBuf::from(format!("/Applications/{app}.app/Contents/MacOS/{app}")));
        }
    }
    let names = [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "microsoft-edge",
        "microsoft-edge-stable",
        "brave-browser",
        "chrome",
        "msedge",
    ];
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for name in names {
                candidates.push(dir.join(name));
                if cfg!(windows) {
                    candidates.push(dir.join(format!("{name}.exe")));
                }
            }
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Pasta temporária apagada ao sair de escopo.
struct Scratch(PathBuf);

impl Scratch {
    fn create_in(base: &Path) -> Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let dir = base.join(format!("epub2pdf-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        Ok(Scratch(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Extrai o EPUB inteiro para `root`, recusando caminhos que escapam da pasta.
fn extract(epub: &mut Epub, root: &Path) -> Result<()> {
    for name in epub.entry_names() {
        if name.ends_with('/') {
            continue;
        }
        let rel = resolve_path("", &name);
        if rel.is_empty() || name.contains("..") && rel != name {
            continue;
        }
        let dest = root.join(&rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(dest, epub.read_bytes(&name)?)?;
    }
    Ok(())
}

fn file_url(path: &Path) -> String {
    let p = path.to_string_lossy().replace('\\', "/");
    let encoded = utf8_percent_encode(&p, PATH_SET).to_string().replace("%3A", ":");
    if encoded.starts_with('/') { format!("file://{encoded}") } else { format!("file:///{encoded}") }
}

#[cfg(unix)]
fn running_as_root() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("Uid:"))
                .and_then(|l| l.split_whitespace().nth(1).map(|u| u == "0"))
        })
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn running_as_root() -> bool {
    false
}

/// Conta as páginas de um PDF gerado pelo Chrome (objetos `/Type /Page`).
fn count_pdf_pages(pdf: &[u8]) -> Option<usize> {
    let needle = b"/Type /Page";
    let mut count = 0;
    let mut i = 0;
    while i + needle.len() < pdf.len() {
        if &pdf[i..i + needle.len()] == needle {
            if pdf[i + needle.len()] != b's' {
                count += 1;
            }
            i += needle.len();
        } else {
            i += 1;
        }
    }
    (count > 0).then_some(count)
}

// ── Montagem do HTML único ───────────────────────────────────────────────

fn escape_text(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
}

fn escape_attr(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            c => out.push(c),
        }
    }
}

struct Rewriter<'a> {
    doc_path: &'a str,
    index: usize,
    spine_index: &'a HashMap<String, usize>,
}

impl Rewriter<'_> {
    /// Reescreve um `href`/`src` para valer dentro do HTML único.
    fn url(&self, value: &str) -> String {
        let v = value.trim();
        if let Some(frag) = v.strip_prefix('#') {
            return format!("#c{}-{frag}", self.index);
        }
        let lower = v.to_ascii_lowercase();
        let has_scheme = lower.split(['/', '?', '#']).next().is_some_and(|first| first.contains(':'));
        if has_scheme || v.is_empty() || v.starts_with("//") {
            return v.to_owned();
        }
        let path = resolve_path(self.doc_path, v);
        let frag = v.split_once('#').map(|(_, f)| f).filter(|f| !f.is_empty());
        if let Some(&j) = self.spine_index.get(&path) {
            return format!("#c{j}-{}", frag.unwrap_or("start"));
        }
        let mut url = utf8_percent_encode(&path, PATH_SET).to_string();
        if let Some(f) = frag {
            url.push('#');
            url.push_str(f);
        }
        url
    }

    fn node(&self, node: NodeRef<'_, Node>, out: &mut String) {
        match node.value() {
            Node::Text(t) => escape_text(t, out),
            Node::Element(el) => {
                let name = el.name();
                if matches!(
                    name,
                    "script"
                        | "iframe"
                        | "object"
                        | "embed"
                        | "noscript"
                        | "base"
                        | "link"
                        | "meta"
                        | "title"
                        | "style"
                ) {
                    return;
                }
                out.push('<');
                out.push_str(name);
                for (key, value) in el.attrs() {
                    if key.starts_with("on") || key.starts_with("xmlns") || key == "xlink" {
                        continue;
                    }
                    out.push(' ');
                    out.push_str(key);
                    out.push_str("=\"");
                    match key {
                        "id" => escape_attr(&format!("c{}-{value}", self.index), out),
                        "href" | "src" | "poster" => escape_attr(&self.url(value), out),
                        _ => escape_attr(value, out),
                    }
                    out.push('"');
                }
                out.push('>');
                if VOID_TAGS.contains(&name) {
                    return;
                }
                for child in node.children() {
                    self.node(child, out);
                }
                out.push_str("</");
                out.push_str(name);
                out.push('>');
            }
            _ => {}
        }
    }
}

/// Monta o documento HTML que reúne todos os capítulos.
fn combine(epub: &mut Epub, opts: &ConvertOptions, progress: &mut dyn FnMut(Progress)) -> Result<String> {
    let spine = epub.spine.clone();
    let spine_index: HashMap<String, usize> =
        spine.iter().enumerate().map(|(i, s)| (s.path.clone(), i)).collect();

    let mut stylesheets: Vec<String> = Vec::new();
    let mut inline_styles: Vec<String> = Vec::new();
    let mut body_html = String::new();

    // A capa entra antes de tudo, se o primeiro capítulo não a mostra.
    if opts.include_cover {
        if let Some(cover) = epub.cover_path().map(str::to_owned) {
            let first = spine.first().map(|s| s.path.clone()).unwrap_or_default();
            let first_text = epub.read_text(&first).unwrap_or_default();
            let file_name = cover.rsplit('/').next().unwrap_or(&cover).to_owned();
            if !first_text.contains(&file_name) {
                body_html.push_str(&format!(
                    "<section class=\"epub-cover\"><img src=\"{}\" alt=\"Capa\"></section>\n",
                    utf8_percent_encode(&cover, PATH_SET)
                ));
            }
        }
    }

    for (i, item) in spine.iter().enumerate() {
        progress(Progress {
            fraction: 0.30 + 0.15 * (i as f32 / spine.len().max(1) as f32),
            message: format!("Montando capítulo {} de {}…", i + 1, spine.len()),
        });
        let Ok(text) = epub.read_text(&item.path) else { continue };
        let dom = Html::parse_document(&prepare_xhtml(&text));

        for node in dom.tree.nodes() {
            let Node::Element(el) = node.value() else { continue };
            match el.name() {
                "link" if el.attr("rel").is_some_and(|r| r.to_ascii_lowercase().contains("stylesheet")) => {
                    if let Some(href) = el.attr("href") {
                        let path = resolve_path(&item.path, href);
                        if !stylesheets.contains(&path) {
                            stylesheets.push(path);
                        }
                    }
                }
                "style" => {
                    let css: String =
                        node.children().filter_map(|c| c.value().as_text().map(|t| t.to_string())).collect();
                    if !css.trim().is_empty() && !inline_styles.contains(&css) {
                        inline_styles.push(css);
                    }
                }
                _ => {}
            }
        }

        let body = dom.tree.nodes().find(|n| matches!(n.value(), Node::Element(e) if e.name() == "body"));
        let Some(body) = body else { continue };
        let rw = Rewriter { doc_path: &item.path, index: i, spine_index: &spine_index };
        let Node::Element(body_el) = body.value() else { continue };
        let class = body_el.attr("class").unwrap_or("");
        let style = body_el.attr("style").unwrap_or("");
        body_html.push_str(&format!("<section class=\"epub-chapter\" id=\"c{i}-start\">\n<div class=\""));
        escape_attr(class, &mut body_html);
        body_html.push_str("\" style=\"");
        escape_attr(style, &mut body_html);
        body_html.push_str("\">\n");
        for child in body.children() {
            rw.node(child, &mut body_html);
        }
        body_html.push_str("\n</div></section>\n");
    }

    let (w, h) = opts.page_size.dimensions_mm();
    let page_numbers =
        if opts.page_numbers { "@bottom-center { content: counter(page); font: 9pt serif; }" } else { "" };
    let lang =
        opts.language.clone().or_else(|| epub.metadata.language.clone()).unwrap_or_else(|| "en".into());
    let title = &epub.metadata.title;

    let mut doc = String::with_capacity(body_html.len() + 4096);
    doc.push_str("<!DOCTYPE html>\n<html lang=\"");
    escape_attr(&lang, &mut doc);
    doc.push_str("\"><head><meta charset=\"utf-8\"><title>");
    escape_text(title, &mut doc);
    doc.push_str("</title>\n");
    // Padrões que o CSS do livro pode sobrescrever.
    doc.push_str(&format!(
        "<style>@page {{ size: {w}mm {h}mm; margin: {m}mm; {page_numbers} }}\n\
         html {{ -webkit-print-color-adjust: exact; print-color-adjust: exact; }}\n\
         body {{ font-size: {size}pt; line-height: 1.35; }}</style>\n",
        m = opts.margin_mm,
        size = opts.font_size_pt
    ));
    for path in &stylesheets {
        doc.push_str(&format!(
            "<link rel=\"stylesheet\" href=\"{}\">\n",
            utf8_percent_encode(path, PATH_SET)
        ));
    }
    for css in &inline_styles {
        doc.push_str("<style>");
        doc.push_str(&css.replace("</style", "<\\/style"));
        doc.push_str("</style>\n");
    }
    // Regras de impressão que valem acima do CSS do livro.
    doc.push_str(
        "<style>.epub-chapter { break-before: page; }\n\
         .epub-chapter:first-child, .epub-cover + .epub-chapter { break-before: auto; }\n\
         .epub-cover { break-after: page; text-align: center; }\n\
         .epub-cover img { max-height: 96vh; }\n\
         img, svg, video { max-width: 100%; }\n\
         img { max-height: 96vh; break-inside: avoid; }\n\
         h1, h2, h3, h4, h5, h6 { break-after: avoid; }</style>\n",
    );
    doc.push_str("</head><body>\n");
    doc.push_str(&body_html);
    doc.push_str("</body></html>\n");
    Ok(doc)
}

const LOAD_TIMEOUT: Duration = Duration::from_secs(180);
const PRINT_TIMEOUT: Duration = Duration::from_secs(900);

/// Argumentos extras para o navegador (ex.: `--no-zygote` em containers),
/// definidos em `EPUB2PDF_BROWSER_ARGS` separados por espaço.
fn extra_browser_args() -> Vec<String> {
    std::env::var("EPUB2PDF_BROWSER_ARGS")
        .map(|v| v.split_whitespace().map(str::to_owned).collect())
        .unwrap_or_default()
}

fn last_lines(path: &Path, n: usize) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<&str> = text.lines().rev().take(n).collect();
    lines.reverse();
    lines.join("\n")
}

/// Abre o navegador, imprime `page_url` em PDF e fecha o navegador.
fn print_with_browser(
    browser: &Path,
    page_url: &str,
    profile: &Path,
    log: &Path,
    progress: &mut dyn FnMut(Progress),
) -> Result<Vec<u8>> {
    let name = browser.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    progress(Progress { fraction: 0.50, message: format!("Abrindo o navegador ({name})…") });

    let mut cmd = Command::new(browser);
    cmd.args([
        "--headless",
        "--disable-gpu",
        "--hide-scrollbars",
        "--mute-audio",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-extensions",
        "--disable-background-networking",
        "--allow-file-access-from-files",
        "--remote-debugging-port=0",
    ]);
    if running_as_root() {
        cmd.args(["--no-sandbox", "--disable-dev-shm-usage"]);
    }
    cmd.args(extra_browser_args());
    cmd.arg(format!("--user-data-dir={}", profile.display())).arg("about:blank");
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::from(std::fs::File::create(log)?));

    let mut child = cmd.spawn().map_err(|e| {
        Error::Engine(format!("não foi possível iniciar o navegador ({}): {e}", browser.display()))
    })?;
    let outcome = drive(&mut child, page_url, profile, progress);
    if outcome.is_ok() {
        // `Browser.close` já foi enviado: dá um instante para o navegador encerrar
        // sozinho (e levar junto os processos auxiliares) antes de forçar.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && matches!(child.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let _ = child.kill();
    let _ = child.wait();

    outcome.map_err(|e| match e {
        Error::Engine(msg) => {
            let tail = last_lines(log, 5);
            Error::Engine(if tail.is_empty() {
                msg
            } else {
                format!("{msg}\n\nSaída do navegador:\n{tail}")
            })
        }
        other => other,
    })
}

/// Conversa com o navegador já iniciado: abre a página e pede o PDF.
fn drive(
    child: &mut Child,
    page_url: &str,
    profile: &Path,
    progress: &mut dyn FnMut(Progress),
) -> Result<Vec<u8>> {
    // 1. O navegador grava a porta de depuração no arquivo DevToolsActivePort.
    let active_port = profile.join("DevToolsActivePort");
    let started = Instant::now();
    let ws_url = loop {
        if let Ok(text) = std::fs::read_to_string(&active_port) {
            let mut lines = text.lines();
            if let (Some(port), Some(path)) = (lines.next(), lines.next()) {
                break format!("ws://127.0.0.1:{}{}", port.trim(), path.trim());
            }
        }
        if let Some(status) = child.try_wait()? {
            return Err(Error::Engine(format!("o navegador encerrou antes de ficar pronto ({status})")));
        }
        if started.elapsed() > Duration::from_secs(45) {
            return Err(Error::Engine("o navegador demorou demais para iniciar".into()));
        }
        std::thread::sleep(Duration::from_millis(100));
    };

    // 2. Cria uma aba e a controla.
    let mut cdp = Cdp::connect(&ws_url)?;
    let quick = Duration::from_secs(30);
    let target = cdp.call(None, "Target.createTarget", json!({ "url": "about:blank" }), quick)?;
    let target_id = target["targetId"]
        .as_str()
        .ok_or_else(|| Error::Engine("o navegador não criou uma aba".into()))?
        .to_owned();
    let attached =
        cdp.call(None, "Target.attachToTarget", json!({ "targetId": target_id, "flatten": true }), quick)?;
    let session = attached["sessionId"]
        .as_str()
        .ok_or_else(|| Error::Engine("não foi possível controlar a aba do navegador".into()))?
        .to_owned();
    let session = session.as_str();

    // 3. Carrega o livro.
    progress(Progress { fraction: 0.60, message: "Carregando o livro no navegador…".into() });
    cdp.call(Some(session), "Page.enable", json!({}), quick)?;
    cdp.call(Some(session), "Page.navigate", json!({ "url": page_url }), quick)?;
    cdp.wait_event(session, "Page.loadEventFired", LOAD_TIMEOUT)?;
    // Garante que as fontes do livro terminaram de carregar.
    let _ = cdp.call(
        Some(session),
        "Runtime.evaluate",
        json!({ "expression": "document.fonts.ready.then(() => true)", "awaitPromise": true, "returnByValue": true }),
        Duration::from_secs(60),
    );

    // 4. Imprime e recebe o PDF em pedaços.
    progress(Progress { fraction: 0.75, message: "Gerando o PDF no navegador…".into() });
    let printed = cdp.call(
        Some(session),
        "Page.printToPDF",
        json!({
            "printBackground": true,
            "preferCSSPageSize": true,
            "displayHeaderFooter": false,
            "transferMode": "ReturnAsStream"
        }),
        PRINT_TIMEOUT,
    )?;
    let handle = printed["stream"]
        .as_str()
        .ok_or_else(|| Error::Engine("o navegador não devolveu o PDF".into()))?
        .to_owned();

    let mut pdf = Vec::new();
    loop {
        let chunk = cdp.call(
            Some(session),
            "IO.read",
            json!({ "handle": handle, "size": 1_048_576 }),
            Duration::from_secs(120),
        )?;
        let data = chunk["data"].as_str().unwrap_or("");
        if chunk["base64Encoded"].as_bool().unwrap_or(false) {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data)
                .map_err(|e| Error::Engine(format!("PDF recebido com erro de codificação: {e}")))?;
            pdf.extend_from_slice(&bytes);
        } else {
            pdf.extend_from_slice(data.as_bytes());
        }
        if chunk["eof"].as_bool().unwrap_or(true) {
            break;
        }
    }
    let _ = cdp.call(Some(session), "IO.close", json!({ "handle": handle }), quick);
    let _ = cdp.call(None, "Browser.close", json!({}), Duration::from_secs(5));
    if pdf.is_empty() {
        return Err(Error::Engine("o navegador devolveu um PDF vazio".into()));
    }
    Ok(pdf)
}

/// Converte usando um navegador Chromium instalado.
pub struct ChromeEngine;

impl Converter for ChromeEngine {
    fn name(&self) -> &'static str {
        "Chrome/Edge"
    }

    fn convert(
        &self,
        epub: &mut Epub,
        opts: &ConvertOptions,
        output: &Path,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<ConvertReport> {
        let started = Instant::now();
        let browser = find_browser().ok_or_else(|| {
            Error::Engine(
                "Nenhum navegador compatível foi encontrado (Chrome, Edge, Chromium ou Brave).\n\
                 Instale um deles ou defina a variável EPUB2PDF_BROWSER com o caminho do executável."
                    .into(),
            )
        })?;

        // Navegadores instalados via snap só enxergam a pasta do usuário.
        let base = if browser.to_string_lossy().contains("/snap/") {
            output
                .parent()
                .filter(|d| !d.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."))
        } else {
            std::env::temp_dir()
        };
        let scratch = Scratch::create_in(&base)?;
        let root = scratch.0.join("book");
        let profile = scratch.0.join("profile");

        progress(Progress { fraction: 0.05, message: "Extraindo o livro…".into() });
        extract(epub, &root)?;

        progress(Progress { fraction: 0.30, message: "Montando o documento…".into() });
        let html = combine(epub, opts, progress)?;
        let page = root.join("__epub2pdf.html");
        std::fs::write(&page, html)?;

        let pdf = print_with_browser(
            &browser,
            &file_url(&page),
            &profile,
            &scratch.0.join("browser.log"),
            progress,
        )?;

        progress(Progress { fraction: 0.97, message: "Gravando o PDF…".into() });
        if let Some(dir) = output.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(output, &pdf)?;

        Ok(ConvertReport {
            output: output.to_path_buf(),
            pages: count_pdf_pages(&pdf),
            bytes: pdf.len() as u64,
            warnings: Vec::new(),
            elapsed: started.elapsed(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_pages_but_not_page_tree() {
        let pdf = b"<< /Type /Pages /Kids [] >> << /Type /Page /X 1 >> << /Type /Page /X 2 >>";
        assert_eq!(count_pdf_pages(pdf), Some(2));
        assert_eq!(count_pdf_pages(b"nada"), None);
    }

    #[test]
    fn builds_file_urls() {
        assert_eq!(file_url(Path::new("/tmp/a b/livro.html")), "file:///tmp/a%20b/livro.html");
        assert_eq!(file_url(Path::new(r"C:\Users\x\l.html")), "file:///C:/Users/x/l.html");
    }

    #[test]
    fn rewrites_internal_and_resource_urls() {
        let spine: HashMap<String, usize> =
            [("OEBPS/a.xhtml".to_owned(), 0), ("OEBPS/b.xhtml".to_owned(), 1)].into_iter().collect();
        let rw = Rewriter { doc_path: "OEBPS/a.xhtml", index: 0, spine_index: &spine };
        assert_eq!(rw.url("#nota"), "#c0-nota");
        assert_eq!(rw.url("b.xhtml#x"), "#c1-x");
        assert_eq!(rw.url("b.xhtml"), "#c1-start");
        assert_eq!(rw.url("img/foto 1.png"), "OEBPS/img/foto%201.png");
        assert_eq!(rw.url("https://exemplo.com/a?b=1"), "https://exemplo.com/a?b=1");
    }
}
