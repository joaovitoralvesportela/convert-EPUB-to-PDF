//! Motores de conversão. Cada motor transforma um `Epub` aberto em um PDF.

pub mod cdp;
pub mod chrome;
pub mod typst_engine;
pub mod typst_markup;

use std::path::Path;

use crate::epub::Epub;
use crate::error::Result;
use crate::options::ConvertOptions;
use crate::{ConvertReport, Progress};

/// Contrato comum dos motores (Typst, Chrome…).
pub trait Converter {
    fn name(&self) -> &'static str;

    fn convert(
        &self,
        epub: &mut Epub,
        opts: &ConvertOptions,
        output: &Path,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<ConvertReport>;
}
