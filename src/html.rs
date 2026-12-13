//! Tradução do XHTML dos capítulos para o modelo intermediário (`model.rs`).
//!
//! O XHTML é lido com um parser HTML5 (`scraper`), que perdoa as imperfeições
//! comuns em EPUBs reais. O CSS do livro é consultado por `css.rs`.

use std::collections::{HashMap, HashSet};

use ego_tree::NodeRef;
use percent_encoding::percent_decode_str;
use scraper::{ElementRef, Html, Node};

use crate::Progress;
use crate::css::{Cascade, Display, ListStyle, Style};
use crate::epub::{Epub, resolve_path};
use crate::error::Result;
use crate::model::*;
use crate::options::ConvertOptions;

const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track",
    "wbr",
];

/// Corrige o que um parser HTML5 entende diferente de XHTML: tags vazias
/// auto-fechadas (`<a id="x"/>`, `<title/>`) viram `<a id="x"></a>`; sem isso o
/// HTML5 as trataria como abertas e engoliria o resto do documento.
pub fn prepare_xhtml(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len() + src.len() / 64);
    let mut i = 0;
    let mut last = 0;
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        if b[i..].starts_with(b"<!--") {
            match src[i + 4..].find("-->") {
                Some(e) => i = i + 4 + e + 3,
                None => break,
            }
            continue;
        }
        let next = b.get(i + 1).copied();
        if matches!(next, Some(b'!' | b'?' | b'/')) {
            i = src[i..].find('>').map_or(b.len(), |e| i + e + 1);
            continue;
        }
        let name_start = i + 1;
        let mut j = name_start;
        while j < b.len() && (b[j].is_ascii_alphanumeric() || matches!(b[j], b':' | b'-' | b'_')) {
            j += 1;
        }
        if j == name_start {
            i += 1;
            continue;
        }
        // Procura o '>' que fecha a tag, respeitando aspas nos atributos.
        let mut k = j;
        let mut quote: Option<u8> = None;
        while k < b.len() {
            match (quote, b[k]) {
                (None, q @ (b'"' | b'\'')) => quote = Some(q),
                (Some(q), c) if c == q => quote = None,
                (None, b'>') => break,
                _ => {}
            }
            k += 1;
        }
        if k >= b.len() {
            break;
        }
        let name = &src[name_start..j];
        let lname = name.to_ascii_lowercase();
        let self_closing = b[k - 1] == b'/' && k > j;
        if self_closing && !VOID_TAGS.contains(&lname.as_str()) {
            out.push_str(&src[last..k - 1]);
            out.push_str("></");
            out.push_str(name);
            out.push('>');
            last = k + 1;
        } else if !self_closing && matches!(lname.as_str(), "script" | "style") {
            // Conteúdo "cru": pula até a tag de fechamento.
            let close = format!("</{lname}");
            match src[k + 1..].to_ascii_lowercase().find(&close) {
                Some(p) => {
                    i = k + 1 + p;
                    continue;
                }
                None => break,
            }
        }
        i = k + 1;
    }
    out.push_str(&src[last..]);
    out
}

// ── Contexto compartilhado entre os capítulos ────────────────────────────

pub struct BuildCx<'e> {
    pub epub: &'e mut Epub,
    pub images: Vec<ImageData>,
    image_ids: HashMap<String, Option<ImageId>>,
    css_cache: HashMap<String, Option<String>>,
    spine_paths: HashSet<String>,
    pub warnings: Vec<String>,
}

impl<'e> BuildCx<'e> {
    pub fn new(epub: &'e mut Epub) -> Self {
        let spine_paths = epub.spine.iter().map(|s| s.path.clone()).collect();
        Self {
            epub,
            images: Vec::new(),
            image_ids: HashMap::new(),
            css_cache: HashMap::new(),
            spine_paths,
            warnings: Vec::new(),
        }
    }

    fn warn(&mut self, msg: String) {
        if !self.warnings.contains(&msg) {
            self.warnings.push(msg);
        }
    }

    /// Carrega (uma única vez) a imagem referenciada por `href` a partir de `doc_path`.
    pub fn load_image(&mut self, doc_path: &str, href: &str) -> Option<ImageId> {
        if href.trim_start().to_ascii_lowercase().starts_with("data:") {
            self.warn("imagens embutidas em data: URI não são suportadas".to_owned());
            return None;
        }
        let path = resolve_path(doc_path, href);
        if let Some(cached) = self.image_ids.get(&path) {
            return *cached;
        }
        let id = match self.epub.read_bytes(&path) {
            Ok(bytes) => match ImageData::from_bytes(bytes) {
                Some(img) => {
                    self.images.push(img);
                    Some(self.images.len() - 1)
                }
                None => {
                    self.warn(format!("imagem em formato não suportado: {path}"));
                    None
                }
            },
            Err(_) => {
                self.warn(format!("imagem não encontrada no EPUB: {path}"));
                None
            }
        };
        self.image_ids.insert(path, id);
        id
    }

    fn css_text(&mut self, path: &str) -> Option<String> {
        if !self.css_cache.contains_key(path) {
            let text = self.epub.read_text(path).ok();
            self.css_cache.insert(path.to_owned(), text);
        }
        self.css_cache[path].clone()
    }

    /// Junta o CSS externo (`<link>`) e embutido (`<style>`) de um documento.
    fn collect_css(&mut self, dom: &Html, doc_path: &str) -> Vec<String> {
        let mut sheets = Vec::new();
        for node in dom.tree.nodes() {
            let Node::Element(el) = node.value() else { continue };
            match el.name() {
                "link" if el.attr("rel").is_some_and(|r| r.to_ascii_lowercase().contains("stylesheet")) => {
                    if let Some(href) = el.attr("href") {
                        if let Some(text) = self.css_text(&resolve_path(doc_path, href)) {
                            sheets.push(text);
                        }
                    }
                }
                "style" => {
                    let text: String =
                        node.children().filter_map(|c| c.value().as_text().map(|t| t.to_string())).collect();
                    sheets.push(text);
                }
                _ => {}
            }
        }
        sheets
    }
}

// ── Montagem do livro ────────────────────────────────────────────────────

/// Lê todos os capítulos do EPUB e monta o modelo intermediário.
pub fn build_book(
    epub: &mut Epub,
    opts: &ConvertOptions,
    progress: &mut dyn FnMut(Progress),
) -> Result<Book> {
    let spine = epub.spine.clone();
    let total = spine.len().max(1);
    let mut cx = BuildCx::new(epub);
    let mut chapters = Vec::with_capacity(spine.len());

    for (i, item) in spine.iter().enumerate() {
        progress(Progress {
            fraction: 0.05 + 0.55 * (i as f32 / total as f32),
            message: format!("Lendo capítulo {} de {}…", i + 1, spine.len()),
        });
        match cx.epub.read_text(&item.path) {
            Ok(text) => chapters.push(build_chapter(&mut cx, &item.path, &text, opts)),
            Err(e) => cx.warn(format!("capítulo ignorado ({}): {e}", item.path)),
        }
    }

    // Capa: usa a página de capa do próprio livro quando existe; senão, a imagem.
    let cover_id = cx.epub.cover_path().map(str::to_owned).and_then(|p| cx.load_image("", &p));
    let mut cover = None;
    if let Some(cid) = cover_id {
        let first_has_cover = chapters.first().is_some_and(|c| c.uses_image(cid));
        if opts.include_cover {
            if !first_has_cover {
                cover = Some(cid);
            }
        } else if chapters.first().is_some_and(|c| c.sole_image() == Some(cid)) {
            chapters.remove(0);
        }
    }

    // Cada arquivo começa em página nova, exceto os "pedaços" em que o Calibre
    // divide capítulos longos (…_split_001.html) que não começam por um título.
    for (idx, ch) in chapters.iter_mut().enumerate() {
        let is_split = ch.path.contains("_split_");
        let starts_with_heading = ch
            .blocks
            .iter()
            .find(|b| !matches!(b, Block::Anchor(_)))
            .is_some_and(|b| matches!(b, Block::Heading { .. }));
        ch.page_break_before = idx > 0 && !(is_split && !starts_with_heading);
    }

    Ok(Book { metadata: cx.epub.metadata.clone(), chapters, images: cx.images, cover, warnings: cx.warnings })
}

fn build_chapter(cx: &mut BuildCx<'_>, path: &str, xhtml: &str, opts: &ConvertOptions) -> Chapter {
    let prepared = prepare_xhtml(xhtml);
    let dom = Html::parse_document(&prepared);
    let css = cx.collect_css(&dom, path);
    let sheets: Vec<&str> = css.iter().map(String::as_str).collect();
    let cascade = Cascade::new(&sheets, opts.use_book_styles);

    let html_style = cascade.compute(dom.root_element(), &Style::default());
    let body = dom.tree.nodes().find(|n| matches!(n.value(), Node::Element(e) if e.name() == "body"));
    let (root, body_style) = match body {
        Some(node) => {
            let style =
                ElementRef::wrap(node).map(|el| cascade.compute(el, &html_style)).unwrap_or(html_style);
            (node, style)
        }
        None => (dom.tree.root(), html_style),
    };

    let mut builder = ChapterBuilder { cx, css: &cascade, doc_path: path, pending: Vec::new() };
    let mut blocks = Vec::new();
    let mut inline = Vec::new();
    if body_style.display != Display::None {
        builder.walk_children(root, &body_style, &mut blocks, &mut inline);
        builder.flush(&mut inline, &mut blocks, &body_style);
    }
    for anchor in std::mem::take(&mut builder.pending) {
        blocks.push(Block::Anchor(anchor));
    }
    Chapter { path: path.to_owned(), blocks, page_break_before: true }
}

// ── Construtor de capítulo ───────────────────────────────────────────────

struct ChapterBuilder<'a, 'c, 'e> {
    cx: &'a mut BuildCx<'e>,
    css: &'a Cascade<'c>,
    doc_path: &'a str,
    /// Âncoras que ainda não encontraram um bloco para se prender.
    pending: Vec<String>,
}

fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "body"
            | "caption"
            | "center"
            | "dd"
            | "details"
            | "dialog"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "header"
            | "hgroup"
            | "html"
            | "li"
            | "main"
            | "nav"
            | "p"
            | "section"
            | "summary"
            | "tbody"
            | "td"
            | "tfoot"
            | "th"
            | "thead"
            | "tr"
            | "ul"
            | "ol"
    )
}

fn is_skipped_tag(tag: &str) -> bool {
    matches!(
        tag,
        "head"
            | "script"
            | "style"
            | "title"
            | "meta"
            | "link"
            | "noscript"
            | "template"
            | "iframe"
            | "object"
            | "audio"
            | "video"
            | "canvas"
            | "button"
            | "select"
            | "textarea"
            | "input"
            | "base"
            | "rp"
    )
}

fn is_pagebreak_marker(el: &ElementRef<'_>) -> bool {
    el.value().attr("epub:type").is_some_and(|t| t.split_whitespace().any(|w| w == "pagebreak"))
        || el.value().attr("role") == Some("doc-pagebreak")
}

fn heading_level(tag: &str) -> Option<u8> {
    match tag {
        "h1" => Some(1),
        "h2" => Some(2),
        "h3" => Some(3),
        "h4" => Some(4),
        "h5" => Some(5),
        "h6" => Some(6),
        _ => None,
    }
}

impl<'d> ChapterBuilder<'_, '_, '_> {
    fn key(&self, id: &str) -> String {
        format!("{}#{}", self.doc_path, id)
    }

    fn id_of(el: &ElementRef<'_>) -> Option<String> {
        let v = el.value();
        let id = v.attr("id").or_else(|| (v.name() == "a").then(|| v.attr("name")).flatten());
        id.filter(|s| !s.is_empty()).map(str::to_owned)
    }

    fn walk_children(
        &mut self,
        node: NodeRef<'d, Node>,
        st: &Style,
        out: &mut Vec<Block>,
        inl: &mut Vec<Inline>,
    ) {
        for child in node.children() {
            self.walk(child, st, out, inl);
        }
    }

    fn walk(&mut self, node: NodeRef<'d, Node>, st: &Style, out: &mut Vec<Block>, inl: &mut Vec<Inline>) {
        match node.value() {
            Node::Text(t) => push_text(inl, t, &st.run),
            Node::Element(_) => {
                if let Some(el) = ElementRef::wrap(node) {
                    self.element(el, st, out, inl);
                }
            }
            _ => {}
        }
    }

    fn element(&mut self, el: ElementRef<'d>, parent: &Style, out: &mut Vec<Block>, inl: &mut Vec<Inline>) {
        let tag = el.value().name();
        if is_skipped_tag(tag) || el.value().attr("hidden").is_some() || is_pagebreak_marker(&el) {
            return;
        }
        let cs = self.css.compute(el, parent);
        if cs.display == Display::None {
            return;
        }

        match tag {
            "br" => inl.push(Inline::LineBreak),
            "hr" => {
                self.flush(inl, out, parent);
                self.emit(out, Block::Rule);
            }
            "img" => {
                if let Some(id) = Self::id_of(&el) {
                    inl.push(Inline::Anchor(self.key(&id)));
                }
                let alt = el.value().attr("alt").unwrap_or("").trim().to_owned();
                if let Some(src) = el.value().attr("src") {
                    if let Some(id) = self.cx.load_image(self.doc_path, src) {
                        inl.push(Inline::Image { id, alt, width_pct: cs.width_pct });
                    }
                }
            }
            "svg" => self.svg(el, &cs, inl),
            "a" => self.link(el, &cs, out, inl),
            "q" => {
                push_text(inl, "“", &cs.run);
                self.walk_children(*el, &cs, out, inl);
                push_text(inl, "”", &cs.run);
            }
            "pre" => self.pre(el, parent, out, inl),
            "ul" | "ol" => self.list(el, &cs, tag == "ol", parent, out, inl),
            "table" => self.table(el, &cs, parent, out, inl),
            "blockquote" | "dd" => {
                self.flush(inl, out, parent);
                if cs.page_break_before {
                    self.emit(out, Block::PageBreak);
                }
                if let Some(id) = Self::id_of(&el) {
                    self.pending.push(self.key(&id));
                }
                let (mut inner, mut line) = (Vec::new(), Vec::new());
                self.walk_children(*el, &cs, &mut inner, &mut line);
                self.flush(&mut line, &mut inner, &cs);
                if !inner.is_empty() {
                    self.emit(out, Block::Quote(inner));
                }
            }
            _ if heading_level(tag).is_some() => {
                self.heading(el, heading_level(tag).unwrap_or(1), &cs, parent, out, inl)
            }
            _ if cs.display == Display::Block || (cs.display == Display::Auto && is_block_tag(tag)) => {
                self.block_container(el, &cs, parent, out, inl)
            }
            _ => {
                if let Some(id) = Self::id_of(&el) {
                    inl.push(Inline::Anchor(self.key(&id)));
                }
                self.walk_children(*el, &cs, out, inl);
            }
        }
    }

    fn block_container(
        &mut self,
        el: ElementRef<'d>,
        cs: &Style,
        parent: &Style,
        out: &mut Vec<Block>,
        inl: &mut Vec<Inline>,
    ) {
        self.flush(inl, out, parent);
        if cs.page_break_before {
            self.emit(out, Block::PageBreak);
        }
        if let Some(id) = Self::id_of(&el) {
            self.pending.push(self.key(&id));
        }
        let mut inner = Vec::new();
        self.walk_children(*el, cs, out, &mut inner);
        self.flush(&mut inner, out, cs);
    }

    fn heading(
        &mut self,
        el: ElementRef<'d>,
        level: u8,
        cs: &Style,
        parent: &Style,
        out: &mut Vec<Block>,
        inl: &mut Vec<Inline>,
    ) {
        self.flush(inl, out, parent);
        if cs.page_break_before {
            self.emit(out, Block::PageBreak);
        }
        if let Some(id) = Self::id_of(&el) {
            self.pending.push(self.key(&id));
        }
        // O tamanho e o negrito dos títulos são definidos pelo motor de PDF.
        let mut hs = cs.clone();
        hs.run.bold = false;
        hs.run.size_pct = 100;

        let (mut nested, mut content) = (Vec::new(), Vec::new());
        self.walk_children(*el, &hs, &mut nested, &mut content);
        let mut flat = Vec::new();
        for b in nested {
            append_block_text(&mut flat, b);
        }
        flat.append(&mut content);
        normalize(&mut flat);

        if has_text(&flat) {
            self.emit(out, Block::Heading { level, content: flat, align: cs.align });
        } else {
            // Título feito só de imagem: trata como um parágrafo centralizado.
            let mut s = cs.clone();
            s.align = Some(Align::Center);
            self.make_paragraph(flat, &s, out);
        }
    }

    fn link(&mut self, el: ElementRef<'d>, cs: &Style, out: &mut Vec<Block>, inl: &mut Vec<Inline>) {
        if let Some(id) = Self::id_of(&el) {
            inl.push(Inline::Anchor(self.key(&id)));
        }
        let (mut nested, mut inner) = (Vec::new(), Vec::new());
        self.walk_children(*el, cs, &mut nested, &mut inner);
        let mut content = Vec::new();
        for b in nested {
            append_block_text(&mut content, b);
        }
        content.append(&mut inner);
        let _ = out;

        match el.value().attr("href").and_then(|h| self.link_target(h)) {
            Some(target) if !content.is_empty() => inl.push(Inline::Link { target, content }),
            _ => inl.extend(content),
        }
    }

    fn link_target(&self, href: &str) -> Option<LinkTarget> {
        let href = href.trim();
        if href.is_empty() {
            return None;
        }
        let lower = href.to_ascii_lowercase();
        if ["http://", "https://", "mailto:", "ftp://"].iter().any(|p| lower.starts_with(p)) {
            return Some(LinkTarget::External(href.to_owned()));
        }
        if let Some(frag) = href.strip_prefix('#') {
            let frag = percent_decode_str(frag).decode_utf8_lossy();
            return Some(LinkTarget::Internal(self.key(&frag)));
        }
        // Qualquer outro esquema (javascript:, tel:, data:…) é ignorado.
        let before_path = href.split(['/', '#', '?']).next().unwrap_or("");
        if before_path.contains(':') {
            return None;
        }
        let path = resolve_path(self.doc_path, href);
        if !self.cx.spine_paths.contains(&path) {
            return None;
        }
        Some(LinkTarget::Internal(match href.split_once('#') {
            Some((_, frag)) if !frag.is_empty() => {
                format!("{path}#{}", percent_decode_str(frag).decode_utf8_lossy())
            }
            _ => path,
        }))
    }

    fn svg(&mut self, el: ElementRef<'d>, cs: &Style, inl: &mut Vec<Inline>) {
        // Capas costumam ser <svg><image xlink:href="capa.jpg"/></svg>.
        for node in el.descendants() {
            let Node::Element(e) = node.value() else { continue };
            if e.name() == "image" {
                let href = e.attrs().find(|(k, _)| *k == "href").map(|(_, v)| v.to_owned());
                if let Some(id) = href.and_then(|h| self.cx.load_image(self.doc_path, &h)) {
                    inl.push(Inline::Image { id, alt: String::new(), width_pct: cs.width_pct });
                }
                return;
            }
        }
        self.cx.warn("desenho SVG embutido no texto ignorado".to_owned());
    }

    fn pre(&mut self, el: ElementRef<'d>, parent: &Style, out: &mut Vec<Block>, inl: &mut Vec<Inline>) {
        self.flush(inl, out, parent);
        let mut text = String::new();
        collect_pre_text(*el, &mut text);
        let text = text.trim_end().to_owned();
        if !text.trim().is_empty() {
            if let Some(id) = Self::id_of(&el) {
                self.pending.push(self.key(&id));
            }
            self.emit(out, Block::Code(text));
        }
    }

    fn list(
        &mut self,
        el: ElementRef<'d>,
        cs: &Style,
        ordered: bool,
        parent: &Style,
        out: &mut Vec<Block>,
        inl: &mut Vec<Inline>,
    ) {
        self.flush(inl, out, parent);
        if let Some(id) = Self::id_of(&el) {
            self.pending.push(self.key(&id));
        }
        let from_attr = match el.value().attr("type") {
            Some("a") => Some(ListNumbering::LowerAlpha),
            Some("A") => Some(ListNumbering::UpperAlpha),
            Some("i") => Some(ListNumbering::LowerRoman),
            Some("I") => Some(ListNumbering::UpperRoman),
            _ => None,
        };
        let numbering = match cs.list_style {
            ListStyle::Numbered(n) => n,
            _ => from_attr.unwrap_or_default(),
        };
        let start = el.value().attr("start").and_then(|s| s.trim().parse::<u32>().ok());

        let mut items: Vec<Vec<Block>> = Vec::new();
        for li in el.children().filter_map(ElementRef::wrap) {
            if li.value().name() != "li" || li.value().attr("hidden").is_some() {
                continue;
            }
            let lcs = self.css.compute(li, cs);
            if lcs.display == Display::None {
                continue;
            }
            if let Some(id) = Self::id_of(&li) {
                self.pending.push(self.key(&id));
            }
            let (mut blocks, mut line) = (Vec::new(), Vec::new());
            self.walk_children(*li, &lcs, &mut blocks, &mut line);
            self.flush(&mut line, &mut blocks, &lcs);
            if !blocks.is_empty() {
                items.push(blocks);
            }
        }
        if items.is_empty() {
            return;
        }
        if cs.list_style == ListStyle::None {
            for block in items.into_iter().flatten() {
                self.emit(out, block);
            }
        } else {
            self.emit(out, Block::List { ordered, start, numbering, items });
        }
    }

    fn table(
        &mut self,
        el: ElementRef<'d>,
        cs: &Style,
        parent: &Style,
        out: &mut Vec<Block>,
        inl: &mut Vec<Inline>,
    ) {
        self.flush(inl, out, parent);
        if let Some(id) = Self::id_of(&el) {
            self.pending.push(self.key(&id));
        }
        // Legenda: vira um parágrafo centralizado antes da tabela.
        for caption in el.children().filter_map(ElementRef::wrap).filter(|c| c.value().name() == "caption") {
            let ccs = self.css.compute(caption, cs);
            let mut line = Vec::new();
            self.walk_children(*caption, &ccs, out, &mut line);
            let mut s = ccs.clone();
            s.align = Some(Align::Center);
            self.flush(&mut line, out, &s);
        }
        let mut rows = Vec::new();
        self.collect_rows(*el, cs, &mut rows);
        if !rows.is_empty() {
            self.emit(out, Block::Table(rows));
        }
    }

    fn collect_rows(&mut self, node: NodeRef<'d, Node>, cs: &Style, rows: &mut Vec<Vec<Cell>>) {
        for child in node.children().filter_map(ElementRef::wrap) {
            match child.value().name() {
                "thead" | "tbody" | "tfoot" => {
                    let s = self.css.compute(child, cs);
                    self.collect_rows(*child, &s, rows);
                }
                "tr" => {
                    let rcs = self.css.compute(child, cs);
                    if rcs.display == Display::None {
                        continue;
                    }
                    let mut cells = Vec::new();
                    for cell in child.children().filter_map(ElementRef::wrap) {
                        if !matches!(cell.value().name(), "td" | "th") {
                            continue;
                        }
                        let ccs = self.css.compute(cell, &rcs);
                        if ccs.display == Display::None {
                            continue;
                        }
                        let colspan = cell
                            .value()
                            .attr("colspan")
                            .and_then(|c| c.trim().parse::<usize>().ok())
                            .unwrap_or(1)
                            .clamp(1, 64);
                        let (mut blocks, mut line) = (Vec::new(), Vec::new());
                        self.walk_children(*cell, &ccs, &mut blocks, &mut line);
                        self.flush(&mut line, &mut blocks, &ccs);
                        cells.push(Cell { blocks, colspan });
                    }
                    if !cells.is_empty() {
                        rows.push(cells);
                    }
                }
                _ => {}
            }
        }
    }

    // ── Parágrafos e âncoras ─────────────────────────────────────────────

    fn flush(&mut self, inl: &mut Vec<Inline>, out: &mut Vec<Block>, st: &Style) {
        if inl.is_empty() {
            return;
        }
        let content = std::mem::take(inl);
        self.make_paragraph(content, st, out);
    }

    fn make_paragraph(&mut self, mut content: Vec<Inline>, st: &Style, out: &mut Vec<Block>) {
        normalize(&mut content);
        if content.is_empty() {
            return;
        }
        if !has_visible(&content) {
            // Só âncoras: espera o próximo bloco para se prender a ele.
            collect_anchors(&content, &mut self.pending);
            return;
        }
        if let Some((id, alt, width_pct)) = sole_image(&content) {
            collect_anchors(&content, &mut self.pending);
            self.emit(out, Block::Image { id, alt, width_pct });
            return;
        }
        self.emit(out, Block::Paragraph(Paragraph { content, align: st.align, no_indent: st.no_indent }));
    }

    /// Adiciona um bloco ao resultado, prendendo nele as âncoras pendentes.
    fn emit(&mut self, out: &mut Vec<Block>, mut block: Block) {
        if !self.pending.is_empty() {
            let anchors: Vec<Inline> =
                std::mem::take(&mut self.pending).into_iter().map(Inline::Anchor).collect();
            match &mut block {
                Block::Paragraph(Paragraph { content, .. }) | Block::Heading { content, .. } => {
                    let mut merged = anchors;
                    merged.append(content);
                    *content = merged;
                }
                _ => {
                    for a in anchors {
                        if let Inline::Anchor(key) = a {
                            out.push(Block::Anchor(key));
                        }
                    }
                }
            }
        }
        out.push(block);
    }
}

// ── Funções auxiliares sobre texto inline ────────────────────────────────

fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_space = false;
    for c in s.chars() {
        if c.is_ascii_whitespace() {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(c);
            last_space = false;
        }
    }
    out
}

fn push_text(inl: &mut Vec<Inline>, raw: &str, style: &RunStyle) {
    let mut s = collapse_ws(raw);
    if s.is_empty() {
        return;
    }
    match inl.last_mut() {
        Some(Inline::Text(t, rs)) if rs == style => {
            if t.ends_with(' ') && s.starts_with(' ') {
                s.remove(0);
            }
            t.push_str(&s);
        }
        _ => inl.push(Inline::Text(s, *style)),
    }
}

fn collect_pre_text(node: NodeRef<'_, Node>, out: &mut String) {
    for child in node.children() {
        match child.value() {
            Node::Text(t) => out.push_str(t),
            Node::Element(e) if e.name() == "br" => out.push('\n'),
            Node::Element(e) if matches!(e.name(), "script" | "style") => {}
            Node::Element(_) => collect_pre_text(child, out),
            _ => {}
        }
    }
}

/// Junta o texto de um bloco ao conteúdo inline (usado quando um bloco aparece
/// dentro de um título ou de um link).
fn append_block_text(content: &mut Vec<Inline>, block: Block) {
    let inner = match block {
        Block::Paragraph(p) => p.content,
        Block::Heading { content, .. } => content,
        Block::Image { id, alt, width_pct } => vec![Inline::Image { id, alt, width_pct }],
        _ => return,
    };
    if !content.is_empty() {
        content.push(Inline::Text(" ".to_owned(), RunStyle::default()));
    }
    content.extend(inner);
}

/// Colapsa espaços entre trechos vizinhos e remove espaços/quebras nas pontas.
pub fn normalize(content: &mut Vec<Inline>) {
    let mut prev_space = true;
    collapse_across(content, &mut prev_space);
    trim_end(content);
}

fn collapse_across(v: &mut Vec<Inline>, prev_space: &mut bool) {
    let old = std::mem::take(v);
    for item in old {
        match item {
            Inline::Text(mut t, st) => {
                if *prev_space && t.starts_with(' ') {
                    t.remove(0);
                }
                if t.is_empty() {
                    continue;
                }
                *prev_space = t.ends_with(' ');
                v.push(Inline::Text(t, st));
            }
            Inline::LineBreak => {
                // Quebras no início do parágrafo não valem nada.
                if v.iter().any(|i| !matches!(i, Inline::Anchor(_))) {
                    v.push(Inline::LineBreak);
                }
                *prev_space = true;
            }
            img @ Inline::Image { .. } => {
                *prev_space = false;
                v.push(img);
            }
            Inline::Link { target, mut content } => {
                collapse_across(&mut content, prev_space);
                if !content.is_empty() {
                    v.push(Inline::Link { target, content });
                }
            }
            a @ Inline::Anchor(_) => v.push(a),
        }
    }
}

fn trim_end(v: &mut Vec<Inline>) {
    loop {
        // Ignora âncoras no fim ao decidir o que aparar.
        let Some(idx) = v.iter().rposition(|i| !matches!(i, Inline::Anchor(_))) else { return };
        match &mut v[idx] {
            Inline::Text(t, _) => {
                let trimmed = t.trim_end_matches(' ').len();
                t.truncate(trimmed);
                if t.is_empty() {
                    v.remove(idx);
                    continue;
                }
                return;
            }
            Inline::LineBreak => {
                v.remove(idx);
            }
            Inline::Link { content, .. } => {
                trim_end(content);
                if content.is_empty() {
                    v.remove(idx);
                    continue;
                }
                return;
            }
            _ => return,
        }
    }
}

fn has_text(v: &[Inline]) -> bool {
    v.iter().any(|i| match i {
        Inline::Text(t, _) => t.chars().any(|c| !c.is_whitespace()),
        Inline::Link { content, .. } => has_text(content),
        _ => false,
    })
}

fn has_visible(v: &[Inline]) -> bool {
    v.iter().any(|i| match i {
        Inline::Text(t, _) => !t.trim().is_empty(),
        Inline::Image { .. } => true,
        Inline::Link { content, .. } => has_visible(content),
        _ => false,
    })
}

fn collect_anchors(v: &[Inline], into: &mut Vec<String>) {
    for i in v {
        match i {
            Inline::Anchor(a) => into.push(a.clone()),
            Inline::Link { content, .. } => collect_anchors(content, into),
            _ => {}
        }
    }
}

/// Se o conteúdo é só uma imagem (possivelmente dentro de um link).
fn sole_image(v: &[Inline]) -> Option<(ImageId, String, Option<f32>)> {
    let mut found = None;
    for i in v {
        match i {
            Inline::Anchor(_) | Inline::LineBreak => {}
            Inline::Text(t, _) if t.trim().is_empty() => {}
            Inline::Image { id, alt, width_pct } if found.is_none() => {
                found = Some((*id, alt.clone(), *width_pct));
            }
            Inline::Link { content, .. } if found.is_none() => found = Some(sole_image(content)?),
            _ => return None,
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_self_closing_tags() {
        let out = prepare_xhtml(
            r#"<html><head><title/></head><body><a id="x"/><p>oi<br/></p><img src="a.png"/></body></html>"#,
        );
        assert!(out.contains("<title></title>"));
        assert!(out.contains(r#"<a id="x"></a>"#));
        assert!(out.contains("<br/>") && out.contains(r#"<img src="a.png"/>"#));
    }

    #[test]
    fn does_not_touch_scripts_and_comments() {
        let src = "<p>a</p><!-- <b/> --><script>if (a<b/>c) {}</script><p>b</p>";
        assert_eq!(prepare_xhtml(src), src);
    }

    #[test]
    fn normalizes_whitespace() {
        let st = RunStyle::default();
        let mut v = Vec::new();
        push_text(&mut v, "  Olá \n  mundo ", &st);
        push_text(&mut v, " !  ", &st);
        normalize(&mut v);
        assert_eq!(v, vec![Inline::Text("Olá mundo !".to_owned(), st)]);
    }
}
