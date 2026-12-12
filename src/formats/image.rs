use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Write};

use image::ImageReader;

use crate::diff::report::{DiffReport, DiffSection, DiffStatus, SectionBody};
use crate::diff::{diff_kv_maps, sha256_file};
use crate::error::UnveilError;
use crate::limits::ExtractLimits;
use crate::probe::{FileProbe, ProbeKind};
use crate::sanitize::sanitize_text;
use crate::traits::{CanonicalText, Confidence, DiffOptions, FormatCodec, FormatId, InputSource};

/// Metadata-only raster image representation (header dimensions, format, size, EXIF, and SHA-256).
/// Note: Does not perform pixel-level diffing.
#[derive(Debug, Clone)]
pub struct ImageModel {
    pub kind: &'static str,
    pub properties: BTreeMap<String, String>,
    pub exif: BTreeMap<String, String>,
}

impl CanonicalText for ImageModel {
    fn write_canonical(&self, out: &mut dyn Write) -> Result<(), UnveilError> {
        writeln!(out, "[image: {} (metadata only)]", self.kind)?;
        for (k, v) in &self.properties {
            writeln!(
                out,
                "{}: {}",
                sanitize_text(k, false),
                sanitize_text(v, false)
            )?;
        }
        if !self.exif.is_empty() {
            writeln!(out)?;
            writeln!(out, "=== EXIF Metadata ===")?;
            for (k, v) in &self.exif {
                writeln!(
                    out,
                    "exif.{}: {}",
                    sanitize_text(k, false),
                    sanitize_text(v, false)
                )?;
            }
        }
        Ok(())
    }
}

pub struct RasterImageCodec;

impl FormatCodec for RasterImageCodec {
    type Model = ImageModel;

    fn id(&self) -> FormatId {
        FormatId::RasterImage
    }

    fn detect(&self, probe: &FileProbe) -> Confidence {
        match probe.classify() {
            ProbeKind::Detected(FormatId::RasterImage) => Confidence::MagicExact,
            _ => Confidence::None,
        }
    }

    fn extract(
        &self,
        input: &InputSource,
        _limits: &ExtractLimits,
        _opts: &DiffOptions,
    ) -> Result<Self::Model, UnveilError> {
        let reader = ImageReader::open(&input.path)?
            .with_guessed_format()
            .map_err(|e| UnveilError::Corrupt {
                format: "image",
                detail: e.to_string(),
            })?;

        let fmt_name = reader.format().map_or("unknown", |f| match f {
            image::ImageFormat::Png => "png",
            image::ImageFormat::Jpeg => "jpeg",
            image::ImageFormat::Gif => "gif",
            image::ImageFormat::WebP => "webp",
            _ => "raster",
        });

        let (width, height) = reader.into_dimensions().map_err(|e| UnveilError::Corrupt {
            format: "image",
            detail: e.to_string(),
        })?;

        let sha = sha256_file(&input.path)?;
        let mut properties = BTreeMap::new();
        properties.insert("format".to_string(), fmt_name.to_string());
        properties.insert("dimensions".to_string(), format!("{width}x{height}"));
        properties.insert("width".to_string(), width.to_string());
        properties.insert("height".to_string(), height.to_string());
        properties.insert("size_bytes".to_string(), input.probe.file_size.to_string());
        properties.insert("full_file_sha256".to_string(), sha);

        let mut exif = BTreeMap::new();
        if let Ok(file) = File::open(&input.path) {
            let mut buf_reader = BufReader::new(file);
            if let Ok(exif_data) = exif::Reader::new().read_from_container(&mut buf_reader) {
                for field in exif_data.fields() {
                    let key = format!("ifd{}.{}", field.ifd_num.index(), field.tag);
                    let val = sanitize_text(
                        &field.display_value().with_unit(&exif_data).to_string(),
                        false,
                    );
                    if !val.is_empty() {
                        exif.insert(key, val);
                    }
                }
            }
        }

        Ok(ImageModel {
            kind: fmt_name,
            properties,
            exif,
        })
    }

    fn diff(
        &self,
        old: &Self::Model,
        new: &Self::Model,
        _opts: &DiffOptions,
    ) -> Result<DiffReport, UnveilError> {
        let prop_changes = diff_kv_maps(&old.properties, &new.properties);
        let exif_changes = diff_kv_maps(&old.exif, &new.exif);

        let changed = !prop_changes.is_empty() || !exif_changes.is_empty();
        let status = if changed {
            DiffStatus::Modified
        } else {
            DiffStatus::Unchanged
        };
        let summary = if !changed {
            format!("Image metadata identical ({})", new.kind)
        } else {
            format!(
                "{} property change(s), {} EXIF change(s) (metadata only; no pixel diff)",
                prop_changes.len(),
                exif_changes.len()
            )
        };

        let mut report = DiffReport::new(Some(FormatId::RasterImage), "", "", status, summary);
        if !prop_changes.is_empty() {
            report.push_section(DiffSection {
                title: "Image Properties".to_string(),
                summary: format!("{} changed", prop_changes.len()),
                body: SectionBody::KeyValues {
                    changes: prop_changes,
                },
            });
        }
        if !exif_changes.is_empty() {
            report.push_section(DiffSection {
                title: "EXIF Metadata".to_string(),
                summary: format!("{} changed", exif_changes.len()),
                body: SectionBody::KeyValues {
                    changes: exif_changes,
                },
            });
        }
        Ok(report)
    }
}
