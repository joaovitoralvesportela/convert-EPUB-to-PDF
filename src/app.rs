//! Janela principal: escolher o EPUB, ajustar as opções e acompanhar a conversão.
//!
//! A conversão roda em outra thread e avisa a interface por um canal
//! (`mpsc`); assim a janela nunca congela, mesmo em livros grandes.

use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use eframe::egui::{self, Color32, RichText};
use epub2pdf::engine::chrome::find_browser;
use epub2pdf::engine::typst_engine::font_families;
use epub2pdf::model::ImageFormat;
use epub2pdf::options::{BUILTIN_SERIF, EngineKind, LANGUAGES, PageSize, ParagraphStyle};
use epub2pdf::{BookInfo, ConvertOptions, ConvertReport, Epub, Progress};

use crate::theme;

/// Mensagens enviadas pelas threads de trabalho para a interface.
enum Msg {
    BookLoaded { path: PathBuf, result: Result<BookInfo, String> },
    Progress(Progress),
    Finished(Result<ConvertReport, String>),
    Fonts(Vec<String>),
}

struct LoadedBook {
    info: BookInfo,
    /// URI e bytes da capa, no formato esperado pelo carregador de imagens do egui.
    cover: Option<(String, Arc<[u8]>)>,
}

enum Job {
    Idle,
    Loading,
    Running { fraction: f32, message: String },
    Done(ConvertReport),
    Failed(String),
}

/// Ações pedidas pela interface, executadas depois de desenhar o quadro.
#[derive(Default)]
struct Actions {
    pick_epub: bool,
    change_output: bool,
    convert: bool,
    open_pdf: bool,
    reveal_pdf: bool,
    reset_options: bool,
}

pub struct App {
    ctx: egui::Context,
    opts: ConvertOptions,
    input: Option<PathBuf>,
    book: Option<LoadedBook>,
    output: Option<PathBuf>,
    job: Job,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    fonts: Vec<String>,
    font_filter: String,
    browser: Option<PathBuf>,
    load_counter: u32,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_file: Option<PathBuf>) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        theme::apply(&cc.egui_ctx);

        let opts =
            cc.storage.and_then(|s| eframe::get_value::<ConvertOptions>(s, "options")).unwrap_or_default();

        let (tx, rx) = mpsc::channel();

        // A busca por fontes instaladas pode demorar: faz em segundo plano.
        let (font_tx, font_ctx) = (tx.clone(), cc.egui_ctx.clone());
        let _ = epub2pdf::spawn_worker(move || {
            let _ = font_tx.send(Msg::Fonts(font_families(true)));
            font_ctx.request_repaint();
        });

        let mut app = Self {
            ctx: cc.egui_ctx.clone(),
            opts,
            input: None,
            book: None,
            output: None,
            job: Job::Idle,
            tx,
            rx,
            fonts: Vec::new(),
            font_filter: String::new(),
            browser: find_browser(),
            load_counter: 0,
        };
        if let Some(path) = initial_file {
            app.open_book(path);
        }
        app
    }

    // ── Estado e tarefas em segundo plano ────────────────────────────────

    fn is_running(&self) -> bool {
        matches!(self.job, Job::Running { .. })
    }

    fn output_path(&self) -> Option<PathBuf> {
        self.output.clone().or_else(|| self.input.as_deref().map(epub2pdf::default_output_path))
    }

    fn can_convert(&self) -> bool {
        self.input.is_some()
            && self.book.is_some()
            && !matches!(self.job, Job::Running { .. } | Job::Loading)
            && (self.opts.engine == EngineKind::Typst || self.browser.is_some())
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Fonts(list) => self.fonts = list,
            Msg::BookLoaded { path, result } => {
                if self.input.as_deref() != Some(path.as_path()) {
                    return; // resposta de um arquivo que já foi trocado
                }
                match result {
                    Ok(mut info) => {
                        self.load_counter += 1;
                        let counter = self.load_counter;
                        let cover = info.cover.take().and_then(|bytes| {
                            let format = ImageFormat::sniff(&bytes).filter(|f| *f != ImageFormat::Svg)?;
                            Some((
                                format!("bytes://cover-{counter}.{}", format.ext()),
                                Arc::<[u8]>::from(bytes),
                            ))
                        });
                        self.book = Some(LoadedBook { info, cover });
                        self.job = Job::Idle;
                    }
                    Err(e) => {
                        self.book = None;
                        self.input = None;
                        self.job = Job::Failed(e);
                    }
                }
            }
            Msg::Progress(p) => {
                if self.is_running() {
                    self.job = Job::Running { fraction: p.fraction.clamp(0.0, 1.0), message: p.message };
                }
            }
            Msg::Finished(result) => {
                self.job = match result {
                    Ok(report) => Job::Done(report),
                    Err(e) => Job::Failed(e),
                };
            }
        }
    }

    fn open_book(&mut self, path: PathBuf) {
        if self.is_running() {
            return;
        }
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("epub")) {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            self.job = Job::Failed(format!("«{name}» não parece ser um arquivo .epub."));
            return;
        }
        self.input = Some(path.clone());
        self.book = None;
        self.output = None;
        self.job = Job::Loading;

        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let spawned = epub2pdf::spawn_worker(move || {
            let result = Epub::open(&path).map(|mut e| e.info()).map_err(|e| e.to_string());
            let _ = tx.send(Msg::BookLoaded { path, result });
            ctx.request_repaint();
        });
        if let Err(e) = spawned {
            self.job = Job::Failed(format!("Não foi possível ler o livro: {e}"));
        }
    }

    fn pick_epub(&mut self) {
        let picked = rfd::FileDialog::new()
            .set_title("Escolha um livro EPUB")
            .add_filter("Livros EPUB", &["epub"])
            .pick_file();
        if let Some(path) = picked {
            self.open_book(path);
        }
    }

    fn change_output(&mut self) {
        let Some(current) = self.output_path() else { return };
        let mut dialog = rfd::FileDialog::new().set_title("Salvar PDF como").add_filter("PDF", &["pdf"]);
        if let Some(dir) = current.parent() {
            dialog = dialog.set_directory(dir);
        }
        if let Some(name) = current.file_name() {
            dialog = dialog.set_file_name(name.to_string_lossy());
        }
        if let Some(mut path) = dialog.save_file() {
            if path.extension().is_none() {
                path.set_extension("pdf");
            }
            self.output = Some(path);
        }
    }

    fn start_conversion(&mut self) {
        let (Some(input), Some(output)) = (self.input.clone(), self.output_path()) else { return };
        let opts = self.opts.clone();
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.job = Job::Running { fraction: 0.0, message: "Iniciando…".into() };

        let spawned = epub2pdf::spawn_worker(move || {
            let (progress_tx, progress_ctx) = (tx.clone(), ctx.clone());
            let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
                epub2pdf::convert_file(&input, &output, &opts, |p| {
                    let _ = progress_tx.send(Msg::Progress(p));
                    progress_ctx.request_repaint();
                })
            }));
            let result = match outcome {
                Ok(r) => r.map_err(|e| e.to_string()),
                Err(_) => Err("Ocorreu um erro interno inesperado durante a conversão.\n\
                               Tente desativar «Usar estilos do livro» ou trocar o motor de conversão."
                    .to_owned()),
            };
            let _ = tx.send(Msg::Finished(result));
            ctx.request_repaint();
        });
        if let Err(e) = spawned {
            self.job = Job::Failed(format!("Não foi possível iniciar a conversão: {e}"));
        }
    }

    // ── Desenho da interface ─────────────────────────────────────────────

    fn header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("EPUB → PDF").heading().strong());
            ui.label(RichText::new("transforme livros digitais em PDF para ler ou imprimir").weak());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                egui::widgets::global_theme_preference_buttons(ui);
            });
        });
    }

    fn book_panel(&mut self, ui: &mut egui::Ui, actions: &mut Actions) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| self.book_contents(ui, actions));
    }

    fn book_contents(&mut self, ui: &mut egui::Ui, actions: &mut Actions) {
        if let Some(book) = &self.book {
            if let Some((uri, bytes)) = &book.cover {
                ui.vertical_centered(|ui| {
                    ui.add(
                        egui::Image::from_bytes(uri.clone(), bytes.clone())
                            .max_size(egui::vec2(210.0, 280.0))
                            .corner_radius(egui::CornerRadius::same(6)),
                    );
                });
                ui.add_space(6.0);
            }
            ui.label(RichText::new(&book.info.title).size(19.0).strong());
            if !book.info.authors.is_empty() {
                ui.label(book.info.authors.join(", "));
            }
            ui.add_space(6.0);
            egui::Grid::new("book_meta").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                ui.label(RichText::new("Idioma").weak());
                ui.label(book.info.language.as_deref().unwrap_or("não informado"));
                ui.end_row();
                if let Some(p) = &book.info.publisher {
                    ui.label(RichText::new("Editora").weak());
                    ui.label(p);
                    ui.end_row();
                }
                ui.label(RichText::new("Conteúdo").weak());
                let n = book.info.chapters;
                ui.label(format!("{n} {}", if n == 1 { "arquivo" } else { "arquivos" }));
                ui.end_row();
            });
            ui.add_space(8.0);
            if let Some(path) = &self.input {
                ui.label(RichText::new(path.display().to_string()).small().weak());
            }
            ui.add_space(6.0);
            if ui.add_enabled(!self.is_running(), egui::Button::new("Escolher outro EPUB…")).clicked() {
                actions.pick_epub = true;
            }
            return;
        }

        // Sem livro: área de soltar arquivo.
        let loading = matches!(self.job, Job::Loading);
        egui::Frame::group(ui.style())
            .corner_radius(egui::CornerRadius::same(12))
            .inner_margin(egui::Margin::same(18))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.add_space(30.0);
                    if loading {
                        ui.spinner();
                        ui.label("Lendo o livro…");
                    } else {
                        ui.label(RichText::new("Arraste um arquivo .epub para cá").size(17.0).strong());
                        ui.label(RichText::new("ou").weak());
                        if ui
                            .add(egui::Button::new("Escolher arquivo…").min_size(egui::vec2(170.0, 34.0)))
                            .clicked()
                        {
                            actions.pick_epub = true;
                        }
                    }
                    ui.add_space(30.0);
                });
            });
    }

    fn settings_panel(&mut self, ui: &mut egui::Ui, actions: &mut Actions) {
        let typst = self.opts.engine == EngineKind::Typst;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            card(ui, "Motor de conversão", |ui| {
                for kind in EngineKind::ALL {
                    ui.radio_value(&mut self.opts.engine, kind, kind.label());
                }
                if self.opts.engine == EngineKind::Chromium {
                    match &self.browser {
                        Some(p) => {
                            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            ui.label(RichText::new(format!("Navegador encontrado: {name}")).color(theme::ok_color(ui)));
                        }
                        None => {
                            ui.label(
                                RichText::new(
                                    "Nenhum navegador encontrado. Instale o Chrome, Edge ou Chromium, \
                                     ou defina EPUB2PDF_BROWSER.",
                                )
                                .color(theme::err_color(ui)),
                            );
                        }
                    }
                    ui.label(
                        RichText::new("Fiel ao visual do EPUB, mas depende do navegador. Ajustes de texto abaixo não se aplicam.")
                            .small()
                            .weak(),
                    );
                } else {
                    ui.label(
                        RichText::new("Compõe o livro como um livro de verdade: hifenização, justificação e marcadores no PDF.")
                            .small()
                            .weak(),
                    );
                }
            });

            card(ui, "Página", |ui| {
                egui::Grid::new("page_grid").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("Tamanho");
                    egui::ComboBox::from_id_salt("paper")
                        .width(220.0)
                        .selected_text(self.opts.page_size.label())
                        .show_ui(ui, |ui| {
                            for p in PageSize::ALL {
                                ui.selectable_value(&mut self.opts.page_size, p, p.label());
                            }
                        });
                    ui.end_row();

                    ui.label("Margem");
                    ui.add(egui::Slider::new(&mut self.opts.margin_mm, 5.0..=40.0).suffix(" mm").fixed_decimals(0));
                    ui.end_row();

                    ui.label("Numeração");
                    ui.checkbox(&mut self.opts.page_numbers, "Números de página");
                    ui.end_row();
                });
            });

            ui.add_enabled_ui(typst, |ui| {
                card(ui, "Texto", |ui| {
                    egui::Grid::new("text_grid").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                        ui.label("Fonte");
                        egui::ComboBox::from_id_salt("font")
                            .width(220.0)
                            .selected_text(self.opts.font_family.clone())
                            .show_ui(ui, |ui| {
                                ui.add(egui::TextEdit::singleline(&mut self.font_filter).hint_text("buscar fonte…"));
                                let filter = self.font_filter.to_lowercase();
                                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                                    let builtin = std::iter::once(BUILTIN_SERIF);
                                    let installed = self.fonts.iter().map(String::as_str).filter(|n| *n != BUILTIN_SERIF);
                                    for name in builtin.chain(installed) {
                                        if filter.is_empty() || name.to_lowercase().contains(&filter) {
                                            let selected = self.opts.font_family == name;
                                            if ui.selectable_label(selected, name).clicked() {
                                                self.opts.font_family = name.to_owned();
                                            }
                                        }
                                    }
                                });
                            });
                        ui.end_row();

                        ui.label("Tamanho");
                        ui.add(egui::Slider::new(&mut self.opts.font_size_pt, 8.0..=18.0).suffix(" pt").fixed_decimals(1).step_by(0.5));
                        ui.end_row();

                        ui.label("Entrelinha");
                        ui.add(egui::Slider::new(&mut self.opts.leading_em, 0.4..=1.2).fixed_decimals(2));
                        ui.end_row();

                        ui.label("Parágrafos");
                        ui.vertical(|ui| {
                            ui.radio_value(&mut self.opts.paragraph_style, ParagraphStyle::Indented, "Recuo na primeira linha");
                            ui.radio_value(&mut self.opts.paragraph_style, ParagraphStyle::Spaced, "Espaço entre parágrafos");
                        });
                        ui.end_row();

                        ui.label("Ajustes");
                        ui.vertical(|ui| {
                            ui.checkbox(&mut self.opts.justify, "Justificar o texto");
                            ui.checkbox(&mut self.opts.hyphenate, "Hifenizar palavras");
                        });
                        ui.end_row();
                    });
                });
            });

            card(ui, "Conteúdo", |ui| {
                egui::Grid::new("content_grid").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("Idioma");
                    let current = self
                        .opts
                        .language
                        .as_deref()
                        .and_then(|c| LANGUAGES.iter().find(|(code, _)| *code == c).map(|(_, n)| (*n).to_owned()))
                        .or_else(|| self.opts.language.clone())
                        .unwrap_or_else(|| "Automático (do livro)".to_owned());
                    egui::ComboBox::from_id_salt("lang").width(220.0).selected_text(current).show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.opts.language, None, "Automático (do livro)");
                        for (code, name) in LANGUAGES {
                            ui.selectable_value(&mut self.opts.language, Some((*code).to_owned()), *name);
                        }
                    });
                    ui.end_row();

                    ui.label("Incluir");
                    ui.vertical(|ui| {
                        ui.checkbox(&mut self.opts.include_cover, "Capa");
                        ui.add_enabled(typst, egui::Checkbox::new(&mut self.opts.generate_toc, "Sumário com números de página"));
                        ui.add_enabled(typst, egui::Checkbox::new(&mut self.opts.use_book_styles, "Usar estilos do livro (itálico, alinhamento…)"));
                        ui.add_enabled(typst, egui::Checkbox::new(&mut self.opts.use_system_fonts, "Usar fontes instaladas no computador"));
                    });
                    ui.end_row();
                });
            });

            ui.horizontal(|ui| {
                if ui.button("Restaurar padrões").clicked() {
                    actions.reset_options = true;
                }
            });
            ui.add_space(6.0);
        });
    }

    fn footer(&mut self, ui: &mut egui::Ui, actions: &mut Actions) {
        let running = self.is_running();

        ui.horizontal(|ui| {
            ui.label(RichText::new("Salvar em").weak());
            let text = self.output_path().map(|p| p.display().to_string()).unwrap_or_else(|| "—".to_owned());
            ui.add(egui::Label::new(RichText::new(text).monospace()).truncate());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(self.input.is_some() && !running, egui::Button::new("Alterar…")).clicked()
                {
                    actions.change_output = true;
                }
            });
        });
        ui.horizontal(|ui| {
            let button =
                egui::Button::new(RichText::new("Converter para PDF").strong().color(Color32::WHITE))
                    .fill(theme::ACCENT)
                    .min_size(egui::vec2(210.0, 40.0));
            if ui.add_enabled(self.can_convert(), button).clicked() {
                actions.convert = true;
            }
            if let Job::Running { fraction, message } = &self.job {
                ui.vertical(|ui| {
                    ui.add(
                        egui::ProgressBar::new(*fraction)
                            .show_percentage()
                            .animate(true)
                            .desired_width(ui.available_width()),
                    );
                    ui.label(RichText::new(message).small());
                });
            }
        });

        match &self.job {
            Job::Done(report) => {
                let report = report.clone();
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("PDF gerado.").strong().color(theme::ok_color(ui)));
                    let pages = report.pages.map(|p| format!("{p} páginas · ")).unwrap_or_default();
                    ui.label(format!("{pages}{} · {}", fmt_bytes(report.bytes), fmt_secs(report.elapsed)));
                    if ui.button("Abrir PDF").clicked() {
                        actions.open_pdf = true;
                    }
                    if ui.button("Mostrar na pasta").clicked() {
                        actions.reveal_pdf = true;
                    }
                });
                if !report.warnings.is_empty() {
                    ui.collapsing(format!("{} aviso(s) da conversão", report.warnings.len()), |ui| {
                        for w in &report.warnings {
                            ui.label(format!("• {w}"));
                        }
                    });
                }
            }
            Job::Failed(message) => {
                ui.label(RichText::new("Não foi possível concluir.").strong().color(theme::err_color(ui)));
                egui::ScrollArea::vertical().max_height(90.0).show(ui, |ui| {
                    ui.label(RichText::new(message).small());
                });
            }
            Job::Loading => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Lendo o livro…");
                });
            }
            Job::Idle if self.book.is_none() => {
                ui.label(RichText::new("Escolha ou arraste um arquivo .epub para começar.").weak());
            }
            _ => {}
        }
    }

    fn drop_overlay(&self, ctx: &egui::Context) {
        if ctx.input(|i| i.raw.hovered_files.is_empty()) {
            return;
        }
        let painter =
            ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop_overlay")));
        let rect = ctx.content_rect();
        painter.rect_filled(rect, egui::CornerRadius::ZERO, Color32::from_black_alpha(175));
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Solte o arquivo .epub para abrir",
            egui::FontId::proportional(28.0),
            Color32::WHITE,
        );
    }

    fn run_actions(&mut self, actions: Actions) {
        if actions.pick_epub {
            self.pick_epub();
        }
        if actions.change_output {
            self.change_output();
        }
        if actions.reset_options {
            self.opts = ConvertOptions::default();
        }
        if actions.convert {
            self.start_conversion();
        }
        if let Job::Done(report) = &self.job {
            if actions.open_pdf {
                let _ = opener::open(&report.output);
            }
            if actions.reveal_pdf {
                let _ = opener::reveal(&report.output);
            }
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(msg) = self.rx.try_recv() {
            self.handle(msg);
        }
        let dropped = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()));
        if let Some(path) = dropped {
            self.open_book(path);
        }
        if matches!(self.job, Job::Running { .. } | Job::Loading) {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut actions = Actions::default();
        let pad = |x: i8, y: i8| egui::Frame::NONE.inner_margin(egui::Margin::symmetric(x, y));

        egui::Panel::top("header").frame(pad(18, 12)).resizable(false).show(ui, |ui| self.header(ui));
        egui::Panel::bottom("footer")
            .frame(pad(18, 12))
            .resizable(false)
            .show(ui, |ui| self.footer(ui, &mut actions));
        egui::Panel::left("book").frame(pad(18, 14)).resizable(false).exact_size(290.0).show(ui, |ui| {
            self.book_panel(ui, &mut actions);
        });
        egui::CentralPanel::default().frame(pad(18, 14)).show(ui, |ui| self.settings_panel(ui, &mut actions));

        self.drop_overlay(ui.ctx());
        self.run_actions(actions);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, "options", &self.opts);
    }
}

/// Bloco com título, usado para agrupar as opções.
fn card(ui: &mut egui::Ui, title: &str, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::group(ui.style())
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).strong().size(16.0));
            ui.add_space(2.0);
            add_contents(ui);
        });
    ui.add_space(8.0);
}

fn fmt_bytes(bytes: u64) -> String {
    let mb = bytes as f64 / 1_048_576.0;
    if mb >= 1.0 {
        format!("{mb:.1} MB").replace('.', ",")
    } else {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    }
}

fn fmt_secs(d: Duration) -> String {
    format!("{:.1} s", d.as_secs_f32()).replace('.', ",")
}
