mod font;
mod generate;
mod pdf;

use clap::{Parser, Subcommand};
use generate::generate_pdfs;
use std::collections::HashMap;
use std::path::Path;

#[derive(Parser)]
#[command(
    name = "Template Based Document Generator",
    version,
    about = "A PDF Processing CLI"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Generate personalized PDFs using a PDF template and CSV data.
    Generate {
        /// Path to the base PDF template.
        pdf_path: String,

        /// Path to the CSV file containing replacement values.
        csv_path: String,
    },
}

fn main() {
    if let Err(e) = run() {
        eprintln!("Error: {}", e);
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Generate { pdf_path, csv_path } => {
            validate_input_files(&pdf_path, &csv_path)?;

            let records = read_csv(&csv_path)?;

            generate_pdfs(&pdf_path, records)?;

            println!("PDF generation completed!");
        }
    }

    Ok(())
}

fn validate_input_files(pdf_path: &str, csv_path: &str) -> Result<(), String> {
    let pdf = Path::new(pdf_path);
    let csv = Path::new(csv_path);

    if !pdf.is_file() {
        return Err(String::from("PDF path must point to a file"));
    }

    if !csv.is_file() {
        return Err(String::from("CSV path must point to a file"));
    }

    // ----------------------------------------------------------------------

    let pdf_canonical = pdf
        .canonicalize()
        .map_err(|e| format!("Cannot resolve PDF path: {}", e))?;

    let csv_canonical = csv
        .canonicalize()
        .map_err(|e| format!("Cannot resolve CSV path: {}", e))?;

    if pdf_canonical == csv_canonical {
        return Err(String::from("PDF file and CSV file cannot be the same"));
    }

    // ----------------------------------------------------------------------

    if pdf
        .extension()
        .and_then(|ext| ext.to_str())
        .is_none_or(|ext| !ext.eq_ignore_ascii_case("pdf"))
    {
        return Err(String::from("Invalid PDF file extension. Expected .pdf"));
    }

    if csv
        .extension()
        .and_then(|ext| ext.to_str())
        .is_none_or(|ext| !ext.eq_ignore_ascii_case("csv"))
    {
        return Err(String::from("Invalid CSV file extension. Expected .csv"));
    }

    Ok(())
}

fn read_csv(csv_path: &str) -> Result<Vec<HashMap<String, String>>, String> {
    let mut reader =
        csv::Reader::from_path(csv_path).map_err(|e| format!("Failed to open CSV: {}", e))?;

    let headers = reader
        .headers()
        .map_err(|e| format!("Failed to read CSV headers: {}", e))?
        .clone();

    println!("Headers: {:?}", headers);

    let mut records = Vec::new();

    for result in reader.records() {
        let record = result.map_err(|e| format!("Failed to read CSV record: {}", e))?;

        let mut row = HashMap::new();

        for (header, value) in headers.iter().zip(record.iter()) {
            row.insert(header.to_string(), value.to_string());
        }

        records.push(row);
    }

    println!("Records: {:#?}", records);

    Ok(records)
}