use crate::pdf;
use lopdf::Document;
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub fn generate_pdfs(pdf_path: &str, records: Vec<HashMap<String, String>>) -> Result<(), String> {
    if records.is_empty() {
        return Err("CSV contains no records".to_string());
    }

    let template = Document::load(pdf_path).map_err(|e| format!("Failed to load PDF: {}", e))?;
    let mut fonts = HashMap::new(); // downloaded fonts, shared by all records
    let mut used_names = HashSet::new();
    let mut outputs = Vec::new();

    // Build every document before writing any, so a bad row leaves no partial batch.
    for (index, record) in records.iter().enumerate() {
        let mut document = template.clone();
        pdf::fill(&mut document, record, &mut fonts, index == 0)
            .map_err(|e| format!("Record {}: {}", index + 1, e))?;
        outputs.push((output_name(record, index, &mut used_names), document));
    }

    let output_dir = Path::new(pdf_path)
        .parent()
        .unwrap_or(Path::new("."))
        .join("generated_pdfs");

    std::fs::create_dir_all(&output_dir)
        .map_err(|e| format!("Failed to create output directory: {}", e))?;

    for (name, mut document) in outputs {
        let output_path = output_dir.join(format!("{}.pdf", name));
        document.compress();
        document
            .save(&output_path)
            .map_err(|e| format!("Failed to save PDF: {}", e))?;
        println!("Generated: {}", output_path.display());
    }

    Ok(())
}

/// FILENAME column if present, else NAME, else `document_N`.
fn output_name(
    record: &HashMap<String, String>,
    index: usize,
    used: &mut HashSet<String>,
) -> String {
    let base: String = ["FILENAME", "NAME"]
        .iter()
        .filter_map(|key| record.get(*key))
        .map(|v| v.trim())
        .find(|v| !v.is_empty())
        .map_or_else(|| format!("document_{}", index + 1), str::to_string)
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();

    let mut name = base.clone();
    let mut n = 2;
    // Lowercased so names differing only by case don't collide on Windows/macOS.
    while !used.insert(name.to_lowercase()) {
        name = format!("{}_{}", base, n);
        n += 1;
    }
    name
}