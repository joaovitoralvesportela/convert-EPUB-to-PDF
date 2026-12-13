//! Gera o código-fonte Typst a partir do modelo intermediário do livro.
//!
//! Todo texto do livro entra no documento como *string literal* Typst
//! (`#"..."`), o que dispensa escapar os caracteres especiais da linguagem
//! (`*`, `_`, `#`, `$`, `@`, `<`…) e preserva o texto exatamente como está.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use crate::model::*;
use crate::options::{ConvertOptions, ParagraphStyle};

/// Ajustes usados nas tentativas de recuperação quando o Typst recusa algo.
#[derive(Debug, Clone, Default)]
pub struct EmitConfig {
    /// Caminhos virtuais (`/img/3.png`) de imagens que não puderam ser decodificadas.
    pub skip_images: HashSet<String>,
    /// Troca tabelas por parágrafos (último recurso para tabelas problemáticas).
    pub flatten_tables: bool,
    /// Não gera âncoras nem links internos (último recurso se o Typst recusar os rótulos).
    pub no_internal_links: bool,
}

/// Gera o documento Typst completo.
pub fn to_typst(book: &Book, opts: &ConvertOptions, cfg: &EmitConfig) -> String {
    let mut em = Emitter::new(book, opts, cfg);
    em.document();
    em.out
}

/// Literal de texto do Typst: `"..."` com escapes.
pub fn typst_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '"' => o.push_str("\\\""),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(o, "\\u{{{:x}}}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Separa "pt-BR" em ("pt", Some("BR")), aceitando também códigos de 3 letras.
pub fn split_language(code: &str) -> (String, Option<String>) {
    let mut parts = code.split(['-', '_']);
    let lang = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    let lang = match lang.as_str() {
        "por" => "pt".to_owned(),
        "eng" => "en".to_owned(),
        "spa" => "es".to_owned(),
        "fra" | "fre" => "fr".to_owned(),
        "deu" | "ger" => "de".to_owned(),
        "ita" => "it".to_owned(),
        l if (2..=3).contains(&l.len()) && l.chars().all(|c| c.is_ascii_lowercase()) => l.to_owned(),
        _ => "en".to_owned(),
    };
    let region = parts
        .next()
        .map(str::trim)
        .filter(|r| r.len() == 2 && r.chars().all(|c| c.is_ascii_alphabetic()))
        .map(str::to_ascii_uppercase);
    (lang, region)
}

fn toc_title(lang: &str) -> &'static str {
    match lang {
        "pt" => "Sumário",
        "es" => "Índice",
        "fr" => "Table des matières",
        "de" => "Inhaltsverzeichnis",
        "it" => "Indice",
        _ => "Contents",
    }
}

const PRELUDE: &str = r##"#set document(title: @TITLE@@AUTHORS@)
#set page(width: @W@mm, height: @H@mm, margin: @M@mm@NUMBERING@)
#set text(font: (@FONTS@), size: @SIZE@pt, lang: "@LANG@"@REGION@, hyphenate: @HYPH@)
#set par(justify: @JUST@, leading: @LEADING@em, spacing: @SPACING@em, first-line-indent: @INDENT@)
#let mono = ("DejaVu Sans Mono", "Liberation Mono", "Courier New")
#let pc(b) = { set align(center); set par(justify: false, first-line-indent: 0pt); b }
#let pr(b) = { set align(right); set par(justify: false, first-line-indent: 0pt); b }
#let pl(b) = { set par(justify: false); b }
#let pj(b) = { set par(justify: true); b }
#let ni(b) = { set par(first-line-indent: 0pt); b }
#let hc(b) = { set align(center); b }
#let hr(b) = { set align(right); b }
#let qt(b) = { set par(first-line-indent: 0pt); pad(left: 1.4em, right: 0.4em, b) }
#show heading: it => {
  set text(weight: "bold", hyphenate: false)
  set par(justify: false, first-line-indent: 0pt)
  let sizes = (1.6em, 1.35em, 1.2em, 1.1em, 1em, 0.95em)
  block(above: 1.8em, below: 1em, sticky: true, width: 100%, text(size: sizes.at(calc.min(it.level, 6) - 1), it.body))
}
#show raw.where(block: true): it => block(width: 100%, fill: luma(245), inset: 6pt, radius: 2pt, text(size: 0.85em, it))
#set list(indent: 0.8em)
#set enum(indent: 0.8em)
#show table: set par(first-line-indent: 0pt, justify: false)
#show list: set par(first-line-indent: 0pt)
#show enum: set par(first-line-indent: 0pt)
"##;

struct Emitter<'a> {
    book: &'a Book,
    opts: &'a ConvertOptions,
    cfg: &'a EmitConfig,
    out: String,
    /// Chave de âncora (já resolvida) → nome do rótulo Typst.
    labels: HashMap<String, String>,
    defined: HashSet<String>,
    emitted: HashSet<String>,
    /// Largura disponível para imagens no contexto atual (pt).
    container_w: f32,
    lang: String,
    /// Dentro do corpo de um título as âncoras não são emitidas: o sumário do
    /// Typst repete o corpo do título e duplicaria os rótulos.
    in_heading: bool,
}

impl<'a> Emitter<'a> {
    fn new(book: &'a Book, opts: &'a ConvertOptions, cfg: &'a EmitConfig) -> Self {
        let (defined, referenced) = collect_targets(book);
        let mut em = Emitter {
            book,
            opts,
            cfg,
            out: String::with_capacity(256 * 1024),
            labels: HashMap::new(),
            defined,
            emitted: HashSet::new(),
            container_w: opts.text_width_pt(),
            lang: String::new(),
            in_heading: false,
        };
        let mut sorted: Vec<&String> = referenced.iter().collect();
        sorted.sort();
        for key in sorted.into_iter().filter(|_| !cfg.no_internal_links) {
            if let Some(effective) = em.effective_key(key) {
                let n = em.labels.len();
                em.labels.entry(effective).or_insert_with(|| format!("a{n}"));
            }
        }
        em
    }

    /// Chave de âncora realmente existente para um destino de link: o próprio
    /// `arquivo#id`, ou o início do arquivo quando o `id` não existe.
    fn effective_key(&self, key: &str) -> Option<String> {
        if self.defined.contains(key) {
            return Some(key.to_owned());
        }
        let (path, _) = key.split_once('#')?;
        self.defined.contains(path).then(|| path.to_owned())
    }

    fn label_for(&self, key: &str) -> Option<&String> {
        self.labels.get(&self.effective_key(key)?)
    }

    // ── Documento ────────────────────────────────────────────────────────

    fn document(&mut self) {
        self.prelude();
        let opts = self.opts;

        if let Some(cover) = self.book.cover {
            self.full_page_image(cover, None);
        }

        // O sumário entra depois das páginas iniciais que são só imagem (a capa).
        let book = self.book;
        let toc_at = book
            .chapters
            .iter()
            .position(|c| !c.sole_image().is_some_and(|id| !self.skipped(id)))
            .unwrap_or(book.chapters.len());

        for (i, chapter) in book.chapters.iter().enumerate() {
            if opts.generate_toc && i == toc_at {
                self.toc();
            }
            if let Some(img) = chapter.sole_image() {
                if !self.skipped(img) {
                    self.full_page_image(img, Some(&chapter.path));
                    continue;
                }
            }
            if chapter.page_break_before {
                self.out.push_str("#pagebreak(weak: true)\n");
            }
            self.anchor(&chapter.path);
            self.blocks(&chapter.blocks);
        }
        if opts.generate_toc && toc_at == book.chapters.len() {
            self.toc();
        }
    }

    fn toc(&mut self) {
        let _ = writeln!(self.out, "#outline(title: [{}], depth: 2)\n#pagebreak()\n", toc_title(&self.lang));
    }

    fn prelude(&mut self) {
        let o = self.opts;
        let m = &self.book.metadata;
        let (w, h) = o.page_size.dimensions_mm();

        let code = o.language.clone().or_else(|| m.language.clone()).unwrap_or_else(|| "en".to_owned());
        let (lang, region) = split_language(&code);
        self.lang = lang.clone();

        let title = if m.title.is_empty() { "Livro".to_owned() } else { m.title.clone() };
        let authors = if m.authors.is_empty() {
            String::new()
        } else {
            let list: Vec<String> = m.authors.iter().map(|a| typst_str(a)).collect();
            // O trailing comma mantém um único autor como array.
            format!(", author: ({},)", list.join(", "))
        };

        let mut fonts: Vec<String> = Vec::new();
        for f in [o.font_family.trim(), crate::options::BUILTIN_SERIF, "New Computer Modern"] {
            if !f.is_empty() && !fonts.iter().any(|x| x.eq_ignore_ascii_case(f)) {
                fonts.push(f.to_owned());
            }
        }
        let fonts = fonts.iter().map(|f| typst_str(f)).collect::<Vec<_>>().join(", ");

        let (spacing, indent) = match o.paragraph_style {
            ParagraphStyle::Indented => (o.leading_em, "(amount: 1.2em, all: false)".to_owned()),
            ParagraphStyle::Spaced => ((o.leading_em + 0.45).max(0.9), "0pt".to_owned()),
        };

        let text = PRELUDE
            .replace("@TITLE@", &typst_str(&title))
            .replace("@AUTHORS@", &authors)
            .replace("@W@", &fmt_num(w))
            .replace("@H@", &fmt_num(h))
            .replace("@M@", &fmt_num(o.margin_mm))
            .replace("@NUMBERING@", if o.page_numbers { ", numbering: \"1\"" } else { "" })
            .replace("@FONTS@", &fonts)
            .replace("@SIZE@", &fmt_num(o.font_size_pt))
            .replace("@LANG@", &lang)
            .replace("@REGION@", &region.map(|r| format!(", region: \"{r}\"")).unwrap_or_default())
            .replace("@HYPH@", if o.hyphenate { "true" } else { "false" })
            .replace("@JUST@", if o.justify { "true" } else { "false" })
            .replace("@LEADING@", &fmt_num(o.leading_em))
            .replace("@SPACING@", &fmt_num(spacing))
            .replace("@INDENT@", &indent);
        self.out.push_str(&text);
        self.out.push('\n');
    }

    fn full_page_image(&mut self, id: ImageId, chapter_path: Option<&str>) {
        let img = &self.book.images[id];
        let path = img.vpath(id);
        if self.cfg.skip_images.contains(&path) {
            return;
        }
        self.out.push_str("#page(margin: 0pt, numbering: none)[");
        if let Some(p) = chapter_path {
            self.anchor(p);
        }
        let _ = write!(
            self.out,
            "#align(center + horizon, image({}, width: 100%, height: 100%, fit: \"contain\"))]\n\n",
            typst_str(&path)
        );
    }

    fn skipped(&self, id: ImageId) -> bool {
        self.cfg.skip_images.contains(&self.book.images[id].vpath(id))
    }

    // ── Âncoras ──────────────────────────────────────────────────────────

    /// Reserva o rótulo de uma âncora, se algum link aponta para ela e ela
    /// ainda não foi emitida.
    fn claim_label(&mut self, key: &str) -> Option<String> {
        if self.emitted.contains(key) {
            return None;
        }
        let label = self.labels.get(key)?.clone();
        self.emitted.insert(key.to_owned());
        Some(label)
    }

    /// Emite um destino de link (só se algum link aponta para ele).
    fn anchor(&mut self, key: &str) {
        if let Some(label) = self.claim_label(key) {
            let _ = write!(self.out, "#metadata(none)<{label}>");
        }
    }

    // ── Blocos ───────────────────────────────────────────────────────────

    fn blocks(&mut self, blocks: &[Block]) {
        for b in blocks {
            self.block(b);
        }
    }

    fn block(&mut self, block: &Block) {
        match block {
            Block::Paragraph(p) => self.paragraph(p),
            Block::Heading { level, content, align } => {
                let mut keys = Vec::new();
                collect_anchor_keys(content, &mut keys);
                let labels: Vec<String> = keys.iter().filter_map(|k| self.claim_label(k)).collect();

                let wrap = match align {
                    Some(Align::Center) => "#hc[",
                    Some(Align::Right) => "#hr[",
                    _ => "",
                };
                self.out.push_str(wrap);
                let _ = write!(self.out, "#heading(level: {})[", (*level).clamp(1, 6));
                self.in_heading = true;
                self.inlines(content);
                self.in_heading = false;
                self.out.push(']');
                // O primeiro rótulo vai no próprio título (o link salta exatamente
                // até ele); os demais, se houver, viram âncoras invisíveis.
                if let Some(first) = labels.first() {
                    let _ = write!(self.out, "<{first}>");
                }
                for extra in labels.iter().skip(1) {
                    let _ = write!(self.out, "#metadata(none)<{extra}>");
                }
                if !wrap.is_empty() {
                    self.out.push(']');
                }
                self.out.push_str("\n\n");
            }
            Block::Image { id, alt, width_pct } => {
                if !self.skipped(*id) {
                    let spec = self.image_call(*id, alt, *width_pct);
                    let _ = write!(self.out, "#align(center, {spec})\n\n");
                }
            }
            Block::Quote(inner) => {
                let saved = self.container_w;
                self.container_w = (saved - 1.8 * self.opts.font_size_pt).max(60.0);
                self.out.push_str("#qt[\n");
                self.blocks(inner);
                self.out.push_str("]\n\n");
                self.container_w = saved;
            }
            Block::List { ordered, start, numbering, items } => {
                let saved = self.container_w;
                self.container_w = (saved - 2.0 * self.opts.font_size_pt).max(60.0);
                if *ordered {
                    let _ = write!(self.out, "#enum(numbering: \"{}\"", numbering.typst_pattern());
                    if let Some(s) = start {
                        let _ = write!(self.out, ", start: {s}");
                    }
                    self.out.push_str(", tight: true,\n");
                } else {
                    self.out.push_str("#list(tight: true,\n");
                }
                for item in items {
                    self.out.push('[');
                    self.blocks(item);
                    self.out.push_str("],\n");
                }
                self.out.push_str(")\n\n");
                self.container_w = saved;
            }
            Block::Code(text) => {
                let _ = write!(self.out, "#raw({}, block: true)\n\n", typst_str(text));
            }
            Block::Table(rows) => self.table(rows),
            Block::Rule => {
                self.out.push_str("#align(center, block(width: 25%, above: 1em, below: 1em, line(length: 100%, stroke: 0.5pt)))\n\n");
            }
            Block::PageBreak => self.out.push_str("#pagebreak(weak: true)\n"),
            Block::Anchor(key) => {
                self.anchor(key);
                self.out.push('\n');
            }
        }
    }

    fn paragraph(&mut self, p: &Paragraph) {
        let default = if self.opts.justify { Align::Justify } else { Align::Left };
        let mut open: Vec<&str> = Vec::new();
        match p.align {
            Some(Align::Center) => open.push("#pc["),
            Some(Align::Right) => open.push("#pr["),
            Some(Align::Left) if default != Align::Left => open.push("#pl["),
            Some(Align::Justify) if default != Align::Justify => open.push("#pj["),
            _ => {
                if p.no_indent && self.opts.paragraph_style == ParagraphStyle::Indented {
                    open.push("#ni[");
                }
            }
        }
        for o in &open {
            self.out.push_str(o);
        }
        self.inlines(&p.content);
        for _ in &open {
            self.out.push(']');
        }
        self.out.push_str("\n\n");
    }

    fn table(&mut self, rows: &[Vec<Cell>]) {
        let ncols = rows.iter().map(|r| r.iter().map(|c| c.colspan).sum::<usize>()).max().unwrap_or(0);
        if ncols == 0 {
            return;
        }
        if self.cfg.flatten_tables {
            for cell in rows.iter().flatten() {
                self.blocks(&cell.blocks);
            }
            return;
        }
        let saved = self.container_w;
        self.container_w = (saved / ncols as f32 - 12.0).max(40.0);
        let _ = writeln!(self.out, "#table(columns: {ncols}, inset: 5pt, stroke: 0.5pt + luma(150),");
        for cell in rows.iter().flatten() {
            if cell.colspan > 1 {
                let _ = write!(self.out, "table.cell(colspan: {})[", cell.colspan);
            } else {
                self.out.push('[');
            }
            self.blocks(&cell.blocks);
            self.out.push_str("],\n");
        }
        self.out.push_str(")\n\n");
        self.container_w = saved;
    }

    // ── Inline ───────────────────────────────────────────────────────────

    fn inlines(&mut self, items: &[Inline]) {
        for i in items {
            self.inline(i);
        }
    }

    fn inline(&mut self, item: &Inline) {
        match item {
            Inline::Text(t, st) => self.run(t, st),
            Inline::LineBreak => self.out.push_str("#linebreak()"),
            Inline::Image { id, alt, width_pct } => {
                if !self.skipped(*id) {
                    let spec = self.image_call(*id, alt, *width_pct);
                    let _ = write!(self.out, "#box({spec})");
                }
            }
            Inline::Anchor(key) => {
                if !self.in_heading {
                    self.anchor(key);
                }
            }
            Inline::Link { target, content } => match target {
                LinkTarget::External(url) => {
                    let _ = write!(self.out, "#link({})[", typst_str(url));
                    self.inlines(content);
                    self.out.push(']');
                }
                LinkTarget::Internal(key) => {
                    if let Some(label) = self.label_for(key).cloned() {
                        let _ = write!(self.out, "#link(<{label}>)[");
                        self.inlines(content);
                        self.out.push(']');
                    } else {
                        self.inlines(content);
                    }
                }
            },
        }
    }

    fn run(&mut self, text: &str, st: &RunStyle) {
        let mut text_args: Vec<String> = Vec::new();
        if st.bold {
            text_args.push("weight: \"bold\"".to_owned());
        }
        if st.italic {
            text_args.push("style: \"italic\"".to_owned());
        }
        if st.mono {
            text_args.push("font: mono".to_owned());
        }
        let scale = if st.mono { st.size_pct as f32 * 0.9 } else { st.size_pct as f32 };
        if (scale - 100.0).abs() >= 4.0 {
            text_args.push(format!("size: {}em", fmt_num(scale / 100.0)));
        }

        // Cada item é (abertura, fechamento); o texto vai no meio.
        let mut wrappers: Vec<String> = Vec::new();
        if !text_args.is_empty() {
            wrappers.push(format!("#text({})[", text_args.join(", ")));
        }
        if st.small_caps {
            wrappers.push("#smallcaps[".to_owned());
        }
        if st.underline {
            wrappers.push("#underline[".to_owned());
        }
        if st.strike {
            wrappers.push("#strike[".to_owned());
        }
        match st.script {
            Script::Super => wrappers.push("#super[".to_owned()),
            Script::Sub => wrappers.push("#sub[".to_owned()),
            Script::Normal => {}
        }
        for w in &wrappers {
            self.out.push_str(w);
        }
        self.out.push('#');
        self.out.push_str(&typst_str(text));
        for _ in &wrappers {
            self.out.push(']');
        }
    }

    /// `image("/img/N.ext", width: …pt)` ajustada para caber no contexto atual.
    fn image_call(&self, id: ImageId, alt: &str, width_pct: Option<f32>) -> String {
        let img = &self.book.images[id];
        // 1 px CSS = 0,75 pt.
        let (nat_w, nat_h) = (img.width as f32 * 0.75, img.height as f32 * 0.75);
        let max_w = self.container_w * width_pct.map_or(1.0, |p| (p / 100.0).clamp(0.05, 1.0));
        let max_h = self.opts.text_height_pt() * 0.88;
        let fit = (max_w / nat_w).min(max_h / nat_h);
        let scale = if width_pct.is_some() { fit } else { fit.min(1.0) };
        let width = (nat_w * scale).max(4.0);
        let mut s = format!("image({}, width: {}pt", typst_str(&img.vpath(id)), fmt_num(width));
        if !alt.is_empty() {
            let _ = write!(s, ", alt: {}", typst_str(alt));
        }
        s.push(')');
        s
    }
}

/// Números sem notação científica e com poucas casas decimais.
fn fmt_num(v: f32) -> String {
    let s = format!("{:.2}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-" { "0".to_owned() } else { s.to_owned() }
}

/// Chaves das âncoras que aparecem (em qualquer nível) num conteúdo inline.
fn collect_anchor_keys(items: &[Inline], out: &mut Vec<String>) {
    for i in items {
        match i {
            Inline::Anchor(k) => out.push(k.clone()),
            Inline::Link { content, .. } => collect_anchor_keys(content, out),
            _ => {}
        }
    }
}

/// Coleta âncoras definidas e destinos de links internos de todo o livro.
fn collect_targets(book: &Book) -> (HashSet<String>, HashSet<String>) {
    fn inlines(items: &[Inline], def: &mut HashSet<String>, refd: &mut HashSet<String>) {
        for i in items {
            match i {
                Inline::Anchor(k) => {
                    def.insert(k.clone());
                }
                Inline::Link { target, content } => {
                    if let LinkTarget::Internal(k) = target {
                        refd.insert(k.clone());
                    }
                    inlines(content, def, refd);
                }
                _ => {}
            }
        }
    }
    fn blocks(items: &[Block], def: &mut HashSet<String>, refd: &mut HashSet<String>) {
        for b in items {
            match b {
                Block::Paragraph(p) => inlines(&p.content, def, refd),
                Block::Heading { content, .. } => inlines(content, def, refd),
                Block::Quote(inner) => blocks(inner, def, refd),
                Block::List { items, .. } => items.iter().for_each(|i| blocks(i, def, refd)),
                Block::Table(rows) => rows.iter().flatten().for_each(|c| blocks(&c.blocks, def, refd)),
                Block::Anchor(k) => {
                    def.insert(k.clone());
                }
                _ => {}
            }
        }
    }
    let (mut def, mut refd) = (HashSet::new(), HashSet::new());
    for ch in &book.chapters {
        def.insert(ch.path.clone());
        blocks(&ch.blocks, &mut def, &mut refd);
    }
    (def, refd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_strings() {
        assert_eq!(typst_str(r#"a "b" \ c"#), r#""a \"b\" \\ c""#);
        assert_eq!(typst_str("*_#$@<>[]"), "\"*_#$@<>[]\"");
        assert_eq!(typst_str("x\u{7}y"), "\"x\\u{7}y\"");
    }

    #[test]
    fn splits_language_codes() {
        assert_eq!(split_language("pt-BR"), ("pt".to_owned(), Some("BR".to_owned())));
        assert_eq!(split_language("por"), ("pt".to_owned(), None));
        assert_eq!(split_language("en_us"), ("en".to_owned(), Some("US".to_owned())));
        assert_eq!(split_language("???"), ("en".to_owned(), None));
    }

    #[test]
    fn formats_numbers() {
        assert_eq!(fmt_num(11.0), "11");
        assert_eq!(fmt_num(0.65), "0.65");
        assert_eq!(fmt_num(215.9), "215.9");
    }
}
