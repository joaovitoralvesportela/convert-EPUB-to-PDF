//! EPUB → PDF: interface gráfica (egui/eframe).
//!
//! A conversão em si vive na biblioteca `epub2pdf`; aqui só há a janela.

// Em release no Windows, não abre uma janela de console junto com o app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod theme;

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("EPUB → PDF")
            .with_inner_size([1020.0, 700.0])
            .with_min_inner_size([840.0, 580.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    // `epub2pdf livro.epub` abre o livro direto (também serve para "Abrir com…").
    let initial_file = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    eframe::run_native("epub2pdf", options, Box::new(|cc| Ok(Box::new(app::App::new(cc, initial_file)))))
}
