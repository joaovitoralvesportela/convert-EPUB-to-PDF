# EPUB → PDF

Conversor de livros **EPUB para PDF** escrito inteiramente em **Rust**, com interface gráfica
([egui/eframe](https://github.com/emilk/egui)) e uma CLI. A diagramação do PDF é feita pelo
[Typst](https://typst.app) usado como biblioteca: o resultado é um PDF de livro de verdade
(texto justificado, hifenização, índice de marcadores, links clicáveis), sem depender de
Calibre, Chrome ou qualquer programa externo.

![Interface do aplicativo](docs/screenshot-gui.png)

Exemplo de resultado (páginas de *Moby-Dick*, domínio público, convertido pelo motor Typst):

![Páginas de um PDF gerado](docs/exemplo-pdf.jpg)

## Recursos

- **Interface gráfica** com arrastar-e-soltar, capa do livro, opções de página/texto, barra de
  progresso e conversão em segundo plano (a janela nunca congela). As opções ficam salvas.
- **CLI** (`epub2pdf-cli`) para uso em scripts e lotes.
- **Dois motores de conversão**, escolhidos na interface:
  - **Typst** (padrão): recompõe o livro com tipografia de livro, 100% Rust, offline.
  - **Chrome/Edge** (opcional): imprime o HTML original com o CSS do livro, para quem quer o
    visual idêntico ao do EPUB. Usa o Chrome, Edge, Chromium ou Brave já instalado.
- Respeita o que importa do CSS do livro: itálico, negrito, versaletes, alinhamento, recuos,
  sobrescrito/subscrito, `display: none`, quebras de página.
- Capa, tabelas (com `colspan`), listas aninhadas, citações, blocos de código, imagens
  (PNG, JPEG, GIF, WebP, SVG), notas e links internos funcionando no PDF.
- Sumário opcional com números de página e marcadores (outline) automáticos no leitor de PDF.
- Tolerante a EPUBs imperfeitos: entidades HTML, tags auto-fechadas, imagens corrompidas ou
  ausentes viram *avisos*, não erros.

## Compilar e executar

Requisitos: **Rust 1.95 ou mais novo** (`rustup update`). Na primeira vez a compilação leva
alguns minutos (Typst e egui são grandes).

```bash
cargo run --release                     # abre a interface gráfica
cargo run --release -- livro.epub       # abre a interface já com o livro carregado
cargo run --release --bin epub2pdf-cli -- livro.epub -o livro.pdf
```

No Linux, a interface precisa de um driver OpenGL e de X11 ou Wayland (já presentes em
praticamente toda instalação desktop). Para compilar só a biblioteca e a CLI, sem as
dependências gráficas: `cargo build --release --no-default-features`.

### Exemplos de CLI

```bash
epub2pdf-cli livro.epub                                 # livro.pdf ao lado do EPUB, A5
epub2pdf-cli livro.epub --paper a4 --font-size 12 --toc # A4, fonte 12 pt, com sumário
epub2pdf-cli livro.epub --font "Georgia" --spaced       # fonte instalada, parágrafos espaçados
epub2pdf-cli livro.epub --engine chrome                 # usa o Chrome/Edge instalado
epub2pdf-cli livro.epub --info                          # só mostra os metadados
```

`epub2pdf-cli --help` lista todas as opções (margem, entrelinha, idioma, `--no-justify`,
`--no-hyphenate`, `--no-page-numbers`, `--no-cover`, `--no-book-styles` etc.).

## Como funciona

```
 livro.epub                                                      livro.pdf
     │                                                               ▲
     ▼                                                               │
 epub.rs ──► html.rs + css.rs ──► model.rs ──► engine/typst_markup.rs ──► engine/typst_engine.rs
 (ZIP, OPF)  (XHTML+CSS → blocos)  (modelo     (modelo → código Typst)     (compila e exporta PDF)
                                  intermediário)
                                      └──────► engine/chrome.rs + cdp.rs (HTML único → navegador → PDF)
```

| Módulo | Responsabilidade |
|---|---|
| `epub.rs` | Abre o ZIP, lê `container.xml` e o OPF (metadados, manifesto, ordem de leitura, capa). |
| `html.rs` | Corrige o XHTML para o parser HTML5 (`scraper`) e o traduz para blocos e texto inline. |
| `css.rs` | Mini-motor de CSS sobre `simplecss`: cascata, especificidade, `!important`, `style=""`. |
| `model.rs` | Modelo intermediário do livro, independente de EPUB e de PDF. |
| `engine/typst_markup.rs` | Gera o código Typst. Todo texto entra como *string literal*, então nenhum caractere do livro precisa ser escapado. |
| `engine/typst_engine.rs` | Monta o "mundo" do Typst (fontes, imagens), compila e exporta o PDF. Se algo for recusado (imagem corrompida, tabela, rótulo), tenta de novo sem o item problemático. |
| `engine/chrome.rs`, `cdp.rs` | Junta os capítulos em um HTML, abre o navegador em modo *headless* e pede o PDF pelo protocolo DevTools (WebSocket). |
| `app.rs`, `theme.rs`, `main.rs` | Interface egui. A conversão roda em outra thread e informa o progresso por um canal `mpsc`. |
| `bin/epub2pdf-cli.rs` | Interface de linha de comando (`clap`). |

Decisões de projeto que valem comentar:

- **EPUB não é página; PDF é.** Alguém precisa fazer a diagramação. Em vez de reinventar quebra
  de linha, hifenização e paginação, o projeto traduz o livro para um modelo simples e delega a
  composição ao Typst, que roda dentro do próprio executável.
- **Parser HTML5 em vez de XML.** EPUBs reais têm `&nbsp;`, `<a id="x"/>` e outras
  impurezas. `prepare_xhtml` expande as tags vazias auto-fechadas antes do parse, porque o HTML5
  trataria `<title/>` como aberta e engoliria o capítulo inteiro.
- **Ordem de leitura.** Cada arquivo do *spine* começa em página nova, exceto os pedaços em que
  o Calibre divide capítulos longos (`…_split_001.html`).
- **Links internos.** Âncoras só são emitidas quando alguma ligação aponta para elas, e o
  rótulo do Typst é preso ao próprio título (o sumário do Typst repete o corpo dos títulos).

## Opções

| Opção | Padrão | Observação |
|---|---|---|
| Tamanho da página | A5 | A4, A5, A6, Carta, Ofício, Bolso |
| Margem | 18 mm | |
| Fonte / tamanho | Libertinus Serif, 11 pt | qualquer fonte instalada no computador |
| Entrelinha | 0,65 em | |
| Parágrafos | recuo na 1ª linha | ou espaço entre parágrafos |
| Justificar / hifenizar | sim / sim | a hifenização usa o idioma do livro |
| Idioma | automático | usa o `dc:language` do EPUB |
| Capa, sumário, estilos do livro | sim, não, sim | |

Fontes embutidas no executável (via `typst-assets`): Libertinus Serif, New Computer Modern e
DejaVu Sans Mono, todas com licenças livres.

## Qual motor usar?

| | Typst | Chrome/Edge |
|---|---|---|
| Resultado | diagramação de livro, uniforme | visual do EPUB, com o CSS do autor |
| Dependências | nenhuma | navegador Chromium instalado |
| Hifenização, justificação, sumário, marcadores | sim | só o que o CSS do livro definir |
| Ajustes de fonte, entrelinha, estilo de parágrafo | sim | não se aplicam |
| Quebras de página do autor | simplificadas | respeitadas (podem gerar páginas quase vazias) |

Para o Chrome: o navegador é procurado nos locais padrão de cada sistema. Use
`EPUB2PDF_BROWSER=/caminho/do/navegador` para apontar outro, e `EPUB2PDF_BROWSER_ARGS` para
passar argumentos extras (por exemplo `--no-zygote` em alguns contêineres).

## Limitações conhecidas

- EPUBs com DRM não podem ser convertidos.
- EPUBs de layout fixo (quadrinhos, livros infantis) perdem o posicionamento no motor Typst;
  o motor Chrome preserva mais, mas não é perfeito.
- No motor Typst: desenhos SVG embutidos no texto e MathML são ignorados ou achatados; notas de
  rodapé viram links para a seção de notas; `rowspan` é ignorado; o CSS suportado é um
  subconjunto (regras dentro de `@media` não são aplicadas); fontes embutidas no EPUB não são
  usadas (vale a fonte escolhida).

## Testes

```bash
cargo test --no-default-features
```

São testes unitários (caminhos do ZIP, codificações, cascata de CSS, escape de texto Typst…) e
de integração, que empacotam `tests/fixtures/sample_book` (tabelas, listas, código, imagem
corrompida, capa em SVG, links internos…) e conferem o modelo e o PDF gerado.

## Ideias para evoluir

- Notas de rodapé reais (`footnote`) a partir de `epub:type="noteref"`.
- Suporte a `rowspan` e a mais propriedades de CSS (margens, bordas, cores).
- Conversão em lote na interface e exportação para PDF/A.
- Empacotamento (instaladores e binários por sistema operacional via GitHub Actions).

## Licenças

Código sob licença MIT (veja `LICENSE`). Usa, entre outros, [Typst](https://github.com/typst/typst)
(Apache-2.0), [egui](https://github.com/emilk/egui) (MIT/Apache-2.0), `scraper`, `simplecss` e
`zip`. As fontes embutidas são distribuídas sob licenças livres (SIL OFL e a licença DejaVu).
