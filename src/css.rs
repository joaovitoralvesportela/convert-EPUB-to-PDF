//! Mini-motor de CSS: aplica às tags do XHTML só as propriedades que importam
//! para um livro (itálico, negrito, alinhamento, recuo, caixa-alta pequena…).
//!
//! Os seletores são resolvidos pela crate `simplecss`; aqui ficam a tradução
//! das declarações e a cascata (especificidade, `!important`, `style=""`).

use scraper::ElementRef;
use simplecss::{AttributeOperator, DeclarationTokenizer, PseudoClass, Selector, StyleSheet};

use crate::model::{Align, ListNumbering, RunStyle, Script};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Display {
    /// Decidido pela tag HTML.
    #[default]
    Auto,
    Block,
    Inline,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStyle {
    Default,
    None,
    Numbered(ListNumbering),
}

/// Estilo calculado de um elemento (somente o subconjunto que usamos).
#[derive(Debug, Clone)]
pub struct Style {
    // Herdadas
    pub run: RunStyle,
    pub align: Option<Align>,
    pub no_indent: bool,
    pub list_style: ListStyle,
    // Não herdadas
    pub display: Display,
    pub page_break_before: bool,
    pub width_pct: Option<f32>,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            run: RunStyle::default(),
            align: None,
            no_indent: false,
            list_style: ListStyle::Default,
            display: Display::Auto,
            page_break_before: false,
            width_pct: None,
        }
    }
}

impl Style {
    /// Estilo inicial de um filho: só as propriedades herdáveis.
    pub fn inherit(&self) -> Style {
        Style {
            run: self.run,
            align: self.align,
            no_indent: self.no_indent,
            list_style: self.list_style,
            ..Style::default()
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Size {
    /// Relativo ao tamanho do pai (`em`, `%`, `smaller`).
    Relative(f32),
    /// Relativo ao tamanho base do corpo (`small`, `1.2rem`, `14px`).
    Absolute(f32),
}

#[derive(Debug, Clone, Copy)]
enum Decl {
    Bold(bool),
    Italic(bool),
    Decoration { underline: bool, strike: bool },
    Mono(bool),
    SmallCaps(bool),
    Script(Script),
    Align(Align),
    Display(Display),
    PageBreakBefore(bool),
    Size(Size),
    NoIndent(bool),
    ListStyle(ListStyle),
    WidthPct(f32),
}

fn parse_decl(name: &str, value: &str) -> Option<Decl> {
    let v = value.trim().to_ascii_lowercase();
    if v.is_empty() || v == "inherit" || v == "initial" || v == "unset" {
        return None;
    }
    let name = name.trim().to_ascii_lowercase();
    match name.as_str() {
        "font-weight" => Some(Decl::Bold(match v.as_str() {
            "bold" | "bolder" => true,
            "normal" | "lighter" => false,
            n => n.parse::<u32>().ok()? >= 600,
        })),
        "font-style" => Some(Decl::Italic(v.starts_with("italic") || v.starts_with("oblique"))),
        "text-decoration" | "text-decoration-line" => {
            Some(Decl::Decoration { underline: v.contains("underline"), strike: v.contains("line-through") })
        }
        "font-variant" | "font-variant-caps" => Some(Decl::SmallCaps(v.contains("small-caps"))),
        "font-family" => Some(Decl::Mono(
            ["monospace", "courier", "consolas", "monaco", "menlo", "lucida console"]
                .iter()
                .any(|m| v.contains(m)),
        )),
        "text-align" => Some(Decl::Align(match v.as_str() {
            "left" | "start" => Align::Left,
            "right" | "end" => Align::Right,
            "center" => Align::Center,
            "justify" => Align::Justify,
            _ => return None,
        })),
        "vertical-align" => match v.as_str() {
            "super" => Some(Decl::Script(Script::Super)),
            "sub" => Some(Decl::Script(Script::Sub)),
            "baseline" => Some(Decl::Script(Script::Normal)),
            _ => None,
        },
        "display" => Some(Decl::Display(match v.as_str() {
            "none" => Display::None,
            "block" | "list-item" | "table" | "flex" | "grid" => Display::Block,
            "inline" | "inline-block" => Display::Inline,
            _ => return None,
        })),
        "page-break-before" | "break-before" => Some(Decl::PageBreakBefore(matches!(
            v.as_str(),
            "always" | "page" | "left" | "right" | "recto" | "verso"
        ))),
        "font-size" => parse_size(&v).map(Decl::Size),
        "text-indent" => {
            let (n, _) = split_number(&v)?;
            Some(Decl::NoIndent(n <= 0.0))
        }
        "list-style-type" | "list-style" => {
            let first = v.split_whitespace().find(|w| {
                matches!(
                    *w,
                    "none"
                        | "decimal"
                        | "lower-alpha"
                        | "lower-latin"
                        | "upper-alpha"
                        | "upper-latin"
                        | "lower-roman"
                        | "upper-roman"
                        | "disc"
                        | "circle"
                        | "square"
                )
            })?;
            Some(Decl::ListStyle(match first {
                "none" => ListStyle::None,
                "decimal" => ListStyle::Numbered(ListNumbering::Decimal),
                "lower-alpha" | "lower-latin" => ListStyle::Numbered(ListNumbering::LowerAlpha),
                "upper-alpha" | "upper-latin" => ListStyle::Numbered(ListNumbering::UpperAlpha),
                "lower-roman" => ListStyle::Numbered(ListNumbering::LowerRoman),
                "upper-roman" => ListStyle::Numbered(ListNumbering::UpperRoman),
                _ => ListStyle::Default,
            }))
        }
        "width" => {
            let (n, unit) = split_number(&v)?;
            (unit == "%" && n > 0.0).then(|| Decl::WidthPct(n.min(100.0)))
        }
        _ => None,
    }
}

/// Separa "1.5em" em (1.5, "em").
fn split_number(v: &str) -> Option<(f32, &str)> {
    let end = v.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+')).unwrap_or(v.len());
    let n: f32 = v[..end].parse().ok()?;
    Some((n, v[end..].trim()))
}

fn parse_size(v: &str) -> Option<Size> {
    Some(match v {
        "xx-small" => Size::Absolute(0.6),
        "x-small" => Size::Absolute(0.75),
        "small" => Size::Absolute(0.89),
        "medium" => Size::Absolute(1.0),
        "large" => Size::Absolute(1.2),
        "x-large" => Size::Absolute(1.5),
        "xx-large" => Size::Absolute(2.0),
        "smaller" => Size::Relative(0.83),
        "larger" => Size::Relative(1.2),
        _ => {
            let (n, unit) = split_number(v)?;
            match unit {
                "%" => Size::Relative(n / 100.0),
                "em" => Size::Relative(n),
                "rem" => Size::Absolute(n),
                "px" => Size::Absolute(n / 16.0),
                "pt" => Size::Absolute(n / 12.0),
                _ => return None,
            }
        }
    })
}

fn apply(st: &mut Style, decl: Decl, parent_size: u16) {
    match decl {
        Decl::Bold(b) => st.run.bold = b,
        Decl::Italic(i) => st.run.italic = i,
        Decl::Decoration { underline, strike } => {
            st.run.underline = underline;
            st.run.strike = strike;
        }
        Decl::Mono(m) => st.run.mono = m,
        Decl::SmallCaps(s) => st.run.small_caps = s,
        Decl::Script(s) => st.run.script = s,
        Decl::Align(a) => st.align = Some(a),
        Decl::Display(d) => st.display = d,
        Decl::PageBreakBefore(b) => st.page_break_before = b,
        Decl::Size(Size::Relative(f)) => st.run.size_pct = clamp_pct(parent_size as f32 * f),
        Decl::Size(Size::Absolute(f)) => st.run.size_pct = clamp_pct(100.0 * f),
        Decl::NoIndent(b) => st.no_indent = b,
        Decl::ListStyle(l) => st.list_style = l,
        Decl::WidthPct(w) => st.width_pct = Some(w),
    }
}

fn clamp_pct(v: f32) -> u16 {
    v.round().clamp(50.0, 250.0) as u16
}

/// Estilo padrão do navegador para as tags que afetam o texto.
fn apply_ua(tag: &str, st: &mut Style, parent_size: u16) {
    match tag {
        "b" | "strong" | "th" | "dt" => st.run.bold = true,
        "i" | "em" | "cite" | "dfn" | "var" | "address" => st.run.italic = true,
        "u" | "ins" => st.run.underline = true,
        "s" | "strike" | "del" => st.run.strike = true,
        "code" | "kbd" | "samp" | "tt" | "pre" => st.run.mono = true,
        "sup" => st.run.script = Script::Super,
        "sub" => st.run.script = Script::Sub,
        "small" => apply(st, Decl::Size(Size::Relative(0.83)), parent_size),
        "big" => apply(st, Decl::Size(Size::Relative(1.2)), parent_size),
        "center" => st.align = Some(Align::Center),
        _ => {}
    }
}

#[derive(Clone, Copy)]
struct El<'a>(ElementRef<'a>);

impl simplecss::Element for El<'_> {
    fn parent_element(&self) -> Option<Self> {
        self.0.parent().and_then(ElementRef::wrap).map(El)
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        self.0.prev_siblings().find_map(ElementRef::wrap).map(El)
    }

    fn has_local_name(&self, name: &str) -> bool {
        self.0.value().name().eq_ignore_ascii_case(name)
    }

    fn attribute_matches(&self, local_name: &str, operator: AttributeOperator<'_>) -> bool {
        self.0.value().attr(local_name).is_some_and(|v| operator.matches(v))
    }

    fn pseudo_class_matches(&self, class: PseudoClass<'_>) -> bool {
        match class {
            PseudoClass::FirstChild => self.prev_sibling_element().is_none(),
            _ => false,
        }
    }
}

struct RuleEntry<'a> {
    selector: Selector<'a>,
    specificity: [u8; 3],
    decls: Vec<(Decl, bool)>,
}

/// Conjunto de folhas de estilo de um capítulo, pronto para consulta.
pub struct Cascade<'a> {
    rules: Vec<RuleEntry<'a>>,
    enabled: bool,
}

impl<'a> Cascade<'a> {
    /// `enabled = false` ignora todo o CSS do livro (só valem os padrões das tags).
    pub fn new(sheets: &[&'a str], enabled: bool) -> Self {
        let mut rules = Vec::new();
        if enabled {
            for &text in sheets {
                for rule in StyleSheet::parse(text).rules {
                    let decls: Vec<(Decl, bool)> = rule
                        .declarations
                        .iter()
                        .filter_map(|d| parse_decl(d.name, d.value).map(|p| (p, d.important)))
                        .collect();
                    if !decls.is_empty() {
                        rules.push(RuleEntry {
                            specificity: rule.selector.specificity(),
                            selector: rule.selector,
                            decls,
                        });
                    }
                }
            }
            // Ordenação estável: empates mantêm a ordem do arquivo.
            rules.sort_by_key(|r| r.specificity);
        }
        Self { rules, enabled }
    }

    /// Calcula o estilo de `el` a partir do estilo do pai.
    pub fn compute(&self, el: ElementRef<'_>, parent: &Style) -> Style {
        let mut st = parent.inherit();
        let parent_size = parent.run.size_pct;
        apply_ua(el.value().name(), &mut st, parent_size);
        if !self.enabled {
            return st;
        }

        let mut important: Vec<Decl> = Vec::new();
        if !self.rules.is_empty() {
            let wrapped = El(el);
            for rule in &self.rules {
                if rule.selector.matches(&wrapped) {
                    for &(decl, imp) in &rule.decls {
                        if imp {
                            important.push(decl);
                        } else {
                            apply(&mut st, decl, parent_size);
                        }
                    }
                }
            }
        }
        if let Some(inline) = el.value().attr("style") {
            for d in DeclarationTokenizer::from(inline) {
                if let Some(decl) = parse_decl(d.name, d.value) {
                    if d.important {
                        important.push(decl);
                    } else {
                        apply(&mut st, decl, parent_size);
                    }
                }
            }
        }
        for decl in important {
            apply(&mut st, decl, parent_size);
        }
        st
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scraper::{Html, Selector as CssSel};

    fn style_of(css: &str, html: &str, selector: &str) -> Style {
        let doc = Html::parse_document(html);
        let cascade = Cascade::new(&[css], true);
        let sel = CssSel::parse(selector).unwrap();
        let el = doc.select(&sel).next().expect("elemento");
        // Percorre a cadeia de ancestrais para herdar corretamente.
        let mut chain: Vec<ElementRef> = el.ancestors().filter_map(ElementRef::wrap).collect();
        chain.reverse();
        let mut st = Style::default();
        for a in chain {
            st = cascade.compute(a, &st);
        }
        cascade.compute(el, &st)
    }

    #[test]
    fn class_italic_and_inheritance() {
        let css = ".it { font-style: italic } p.c { text-align: center; text-indent: 0 }";
        let html = r#"<body><p class="c"><span class="it">x <b>y</b></span></p></body>"#;
        let b = style_of(css, html, "b");
        assert!(b.run.italic && b.run.bold);
        assert_eq!(b.align, Some(Align::Center));
        assert!(b.no_indent);
    }

    #[test]
    fn specificity_and_important() {
        let css = "p { font-weight: bold !important } #a { font-weight: normal } p { font-style: italic }";
        let html = r#"<body><p id="a">t</p></body>"#;
        let p = style_of(css, html, "p");
        assert!(p.run.bold, "!important vence");
        assert!(p.run.italic);
    }

    #[test]
    fn relative_sizes() {
        let css = ".s { font-size: 80% }";
        let html = r#"<body><p><span class="s">a</span></p></body>"#;
        assert_eq!(style_of(css, html, "span").run.size_pct, 80);
    }
}
