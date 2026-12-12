#[cfg(feature = "archive")]
pub mod archive;
#[cfg(feature = "docx")]
pub mod docx;
#[cfg(feature = "excel")]
pub mod excel;
#[cfg(feature = "image")]
pub mod image;
#[cfg(any(feature = "parquet", feature = "parquet-pure"))]
pub mod parquet;
#[cfg(feature = "pdf")]
pub mod pdf;
#[cfg(feature = "sqlite")]
pub mod sqlite;

use crate::traits::FormatRegistry;

/// Build the default `FormatRegistry` populated with all compiled-in codecs.
#[must_use]
pub fn default_registry() -> FormatRegistry {
    let mut registry = FormatRegistry::new();
    #[cfg(feature = "archive")]
    registry.register(archive::ArchiveCodec);
    #[cfg(feature = "docx")]
    registry.register(docx::DocxCodec);
    #[cfg(feature = "excel")]
    registry.register(excel::ExcelCodec);
    #[cfg(feature = "image")]
    registry.register(image::RasterImageCodec);
    #[cfg(any(feature = "parquet", feature = "parquet-pure"))]
    registry.register(parquet::ParquetCodec);
    #[cfg(feature = "pdf")]
    registry.register(pdf::PdfCodec);
    #[cfg(feature = "sqlite")]
    registry.register(sqlite::SqliteCodec);
    registry
}
