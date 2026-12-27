use std::path::Path;

const FONT_DIR: &str = "fonts";
const REPOSITORY: &str = "https://raw.githubusercontent.com/google/fonts/main";

/// Returns the font called `name` (as written in the PDF, e.g.
/// "AlexBrush-Regular"). Uses `fonts/<name>.ttf` if it exists; otherwise
/// downloads it from the Google Fonts repository and saves it there.
pub fn load(name: &str) -> Result<Vec<u8>, String> {
    // The name comes from the PDF, so never let it form an arbitrary path.
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(format!("Unsupported font name in PDF: '{}'", name));
    }

    let path = Path::new(FONT_DIR).join(format!("{}.ttf", name));
    if path.is_file() {
        return std::fs::read(&path)
            .map_err(|e| format!("Failed to read {}: {}", path.display(), e));
    }

    // Helvetica and Arial are not free; Arimo has the same letter widths as Arial.
    let (family, style) = name.split_once('-').unwrap_or((name, "Regular"));
    if style == "Regular" && (family.starts_with("Helvetica") || family == "ArialMT") {
        println!("{} is not freely available; using Arimo instead", name);
        return load("Arimo-Regular");
    }

    println!("Downloading font {}...", name);
    let bytes = download(name).map_err(|e| {
        format!(
            "Could not download font {}: {}\nSave the .ttf yourself as {}",
            name,
            e,
            path.display()
        )
    })?;

    std::fs::create_dir_all(FONT_DIR)
        .map_err(|e| format!("Failed to create fonts folder: {}", e))?;
    std::fs::write(&path, &bytes)
        .map_err(|e| format!("Failed to save {}: {}", path.display(), e))?;
    println!("Saved {}", path.display());

    Ok(bytes)
}

fn download(name: &str) -> Result<Vec<u8>, String> {
    let (family, style) = name.split_once('-').unwrap_or((name, "Regular"));
    let family_dir = family.to_ascii_lowercase();

    let mut files = vec![format!("{family}-{style}.ttf")];
    // A variable font's default instance is its Regular.
    if style == "Regular" {
        files.push(format!("{family}%5Bwght%5D.ttf"));
    }

    // The repository groups families by licence.
    for licence in ["ofl", "apache", "ufl"] {
        for file in &files {
            let url = format!("{REPOSITORY}/{licence}/{family_dir}/{file}");

            match ureq::get(&url).call() {
                Ok(mut response) => {
                    return response.body_mut().read_to_vec().map_err(|e| e.to_string());
                }
                Err(ureq::Error::StatusCode(404)) => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
    }

    Err("not found in Google Fonts".to_string())
}