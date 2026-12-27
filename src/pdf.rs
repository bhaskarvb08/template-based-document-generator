//! Replaces `{{HEADER}}` placeholders by editing the text operators that draw them.

use crate::font;
use lopdf::content::{Content, Operation};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Widest a centred value may be, as a fraction of page width, before shrinking.
const MAX_WIDTH_RATIO: f32 = 0.43;

type Matrix = [f32; 6];
const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `a` applied first, then `b`.
fn mul(a: Matrix, b: Matrix) -> Matrix {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

fn shift(x: f32, y: f32) -> Matrix {
    [1.0, 0.0, 0.0, 1.0, x, y]
}

fn numbers(operands: &[Object]) -> Vec<f32> {
    operands.iter().filter_map(|o| o.as_float().ok()).collect()
}

fn matrix(operands: &[Object]) -> Matrix {
    numbers(operands).try_into().unwrap_or(IDENTITY)
}

fn resolve<'a>(doc: &'a Document, object: &'a Object) -> Option<&'a Object> {
    doc.dereference(object).ok().map(|(_, o)| o)
}

fn sub_dict<'a>(doc: &'a Document, dict: &'a Dictionary, key: &[u8]) -> Option<&'a Dictionary> {
    resolve(doc, dict.get(key).ok()?)?.as_dict().ok()
}

// ---------------------------------------------------------------- template fonts

#[derive(Default)]
struct PdfFont {
    base_name: String,
    two_byte: bool,
    widths: HashMap<u16, f32>,
    default_width: f32,
    text: HashMap<u16, String>,
}

impl PdfFont {
    fn width(&self, code: u16) -> f32 {
        *self.widths.get(&code).unwrap_or(&self.default_width)
    }

    /// Codes for `value`, if this (usually subsetted) font has every character.
    fn encode(&self, value: &str) -> Option<Vec<u16>> {
        value
            .chars()
            .map(|c| {
                self.text
                    .iter()
                    .filter(|(code, t)| t.chars().eq([c]) && self.width(**code) > 0.0)
                    .map(|(code, _)| *code)
                    .min()
            })
            .collect()
    }

    fn read(doc: &Document, dict: &Dictionary) -> PdfFont {
        let mut font = PdfFont::default();
        let base = dict
            .get(b"BaseFont")
            .and_then(|o| o.as_name())
            .unwrap_or(b"");
        let base = String::from_utf8_lossy(base);
        font.base_name = base.split_once('+').map_or(&*base, |(_, n)| n).to_string();
        font.two_byte = dict.get(b"Subtype").and_then(|o| o.as_name()).ok() == Some(b"Type0");

        if font.two_byte {
            font.default_width = 1000.0;
            let descendant = dict
                .get(b"DescendantFonts")
                .ok()
                .and_then(|o| resolve(doc, o)?.as_array().ok()?.first())
                .and_then(|o| resolve(doc, o)?.as_dict().ok());
            if let Some(d) = descendant {
                if let Ok(dw) = d.get(b"DW").and_then(|o| o.as_float()) {
                    font.default_width = dw;
                }
                let w = d
                    .get(b"W")
                    .ok()
                    .and_then(|o| resolve(doc, o)?.as_array().ok());
                let mut items = w.into_iter().flatten().filter_map(|o| resolve(doc, o));
                // Two forms: `first [w w w]` or `first last w`.
                while let (Some(first), Some(next)) = (items.next(), items.next()) {
                    let first = first.as_float().unwrap_or(0.0) as u16;
                    if let Ok(list) = next.as_array() {
                        for (i, w) in list.iter().enumerate() {
                            let w = w.as_float().unwrap_or(0.0);
                            font.widths.insert(first.saturating_add(i as u16), w);
                        }
                    } else if let Some(w) = items.next().and_then(|o| o.as_float().ok()) {
                        for code in first..=next.as_float().unwrap_or(0.0) as u16 {
                            font.widths.insert(code, w);
                        }
                    }
                }
            }
        } else {
            let first = dict.get(b"FirstChar").and_then(|o| o.as_i64()).unwrap_or(0) as u16;
            let widths = dict.get(b"Widths").ok();
            let widths = widths.and_then(|o| resolve(doc, o)?.as_array().ok());
            for (i, w) in widths.into_iter().flatten().enumerate() {
                font.widths
                    .insert(first + i as u16, w.as_float().unwrap_or(0.0));
            }
            font.default_width = 500.0;
            for code in 32..127u16 {
                font.text.insert(code, (code as u8 as char).to_string());
            }
        }

        if let Some(stream) = dict
            .get(b"ToUnicode")
            .ok()
            .and_then(|o| resolve(doc, o)?.as_stream().ok())
        {
            let data = stream
                .decompressed_content()
                .unwrap_or_else(|_| stream.content.clone());
            read_cmap(&String::from_utf8_lossy(&data), &mut font.text);
        }

        font
    }
}

fn read_cmap(cmap: &str, out: &mut HashMap<u16, String>) {
    let spaced = cmap.replace('<', " <").replace('>', "> ");
    let spaced = spaced.replace('[', " [ ").replace(']', " ] ");
    let hex = |t: &str| -> Vec<u16> {
        let digits: Vec<u8> = t.bytes().filter(u8::is_ascii_hexdigit).collect();
        digits
            .chunks(4)
            .filter_map(|c| u16::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok())
            .collect()
    };
    let text = |units: &[u16]| String::from_utf16_lossy(units);
    let mut tokens = spaced.split_whitespace();

    while let Some(token) = tokens.next() {
        if token == "beginbfchar" {
            while let Some(code) = tokens.next().filter(|t| *t != "endbfchar") {
                let value = hex(tokens.next().unwrap_or(""));
                if let Some(&code) = hex(code).first() {
                    out.insert(code, text(&value));
                }
            }
        } else if token == "beginbfrange" {
            while let Some(low) = tokens.next().filter(|t| *t != "endbfrange") {
                let low = hex(low).first().copied().unwrap_or(0);
                let high = tokens.next().map(hex).and_then(|v| v.first().copied());
                let high = high.unwrap_or(low);
                let next = tokens.next().unwrap_or("");
                if next == "[" {
                    let list = tokens.by_ref().take_while(|t| *t != "]");
                    for (code, value) in (low..=high).zip(list) {
                        out.insert(code, text(&hex(value)));
                    }
                } else {
                    let mut value = hex(next);
                    for code in low..=high {
                        out.insert(code, text(&value));
                        if let Some(last) = value.last_mut() {
                            *last = last.wrapping_add(1);
                        }
                    }
                }
            }
        }
    }
}

// ------------------------------------------------------------------- page layout

/// A content stream with its resources: the page itself or a form XObject.
struct Source {
    id: ObjectId,
    is_page: bool,
    ops: Vec<Operation>,
    resources: Dictionary,
    fonts: HashMap<Vec<u8>, PdfFont>,
}

#[derive(Clone)]
struct Glyph {
    source: usize,
    op: usize,
    font: Vec<u8>,
    size: f32,
    code: u16,
    /// Text-space to stream-space matrix at this glyph.
    tm: Matrix,
    /// Stream space to page space.
    ctm: Matrix,
    x: f32,
    y: f32,
    advance: f32,
}

#[derive(Clone)]
struct State {
    ctm: Matrix,
    font: Vec<u8>,
    size: f32,
    char_space: f32,
    word_space: f32,
    scale: f32,
    leading: f32,
}

fn walk(
    doc: &Document,
    sources: &mut Vec<Source>,
    glyphs: &mut Vec<Glyph>,
    index: usize,
    mut state: State,
    depth: u8,
) {
    let ops = sources[index].ops.clone();
    let mut stack = Vec::new();
    let (mut tm, mut line) = (IDENTITY, IDENTITY);

    for (op_index, op) in ops.iter().enumerate() {
        let n = numbers(&op.operands);
        let first = n.first().copied().unwrap_or(0.0);
        match op.operator.as_str() {
            "q" => stack.push(state.clone()),
            "Q" => state = stack.pop().unwrap_or(state),
            "cm" => state.ctm = mul(matrix(&op.operands), state.ctm),
            "BT" => (tm, line) = (IDENTITY, IDENTITY),
            "Tf" => {
                if let Some(name) = op.operands.first().and_then(|o| o.as_name().ok()) {
                    state.font = name.to_vec();
                }
                state.size = n.last().copied().unwrap_or(0.0);
            }
            "Tc" => state.char_space = first,
            "Tw" => state.word_space = first,
            "Tz" => state.scale = first / 100.0,
            "TL" => state.leading = first,
            "Tm" => {
                line = matrix(&op.operands);
                tm = line;
            }
            "Td" | "TD" if n.len() == 2 => {
                if op.operator == "TD" {
                    state.leading = -n[1];
                }
                line = mul(shift(n[0], n[1]), line);
                tm = line;
            }
            "T*" => {
                line = mul(shift(0.0, -state.leading), line);
                tm = line;
            }
            "Tj" | "TJ" | "'" | "\"" => {
                if op.operator == "\"" && n.len() >= 2 {
                    (state.word_space, state.char_space) = (n[0], n[1]);
                }
                if op.operator == "'" || op.operator == "\"" {
                    line = mul(shift(0.0, -state.leading), line);
                    tm = line;
                }
                let items: Vec<&Object> = match op.operands.last() {
                    Some(Object::Array(a)) => a.iter().collect(),
                    other => other.into_iter().collect(),
                };
                let Some(font) = sources[index].fonts.get(&state.font) else {
                    continue;
                };
                for item in items {
                    let Ok(bytes) = item.as_str() else {
                        let kern = item.as_float().unwrap_or(0.0);
                        let dx = -kern / 1000.0 * state.size * state.scale;
                        tm = mul(shift(dx, 0.0), tm);
                        continue;
                    };
                    for chunk in bytes.chunks(if font.two_byte { 2 } else { 1 }) {
                        let code = chunk.iter().fold(0u16, |v, &b| (v << 8) | u16::from(b));
                        let space = if !font.two_byte && code == 32 {
                            state.word_space
                        } else {
                            0.0
                        };
                        let advance =
                            (font.width(code) / 1000.0 * state.size + state.char_space + space)
                                * state.scale;
                        let page = mul(tm, state.ctm);
                        glyphs.push(Glyph {
                            source: index,
                            op: op_index,
                            font: state.font.clone(),
                            size: state.size,
                            code,
                            tm,
                            ctm: state.ctm,
                            x: page[4],
                            y: page[5],
                            advance: advance * page[0],
                        });
                        tm = mul(shift(advance, 0.0), tm);
                    }
                }
            }
            "Do" if depth < 8 => {
                let name = op.operands.first().and_then(|o| o.as_name().ok());
                let xobject = name
                    .and_then(|name| {
                        sub_dict(doc, &sources[index].resources, b"XObject")?
                            .get(name)
                            .ok()
                    })
                    .and_then(|o| o.as_reference().ok());
                if let Some(id) = xobject
                    && let Ok(stream) = doc.get_object(id).and_then(|o| o.as_stream())
                    && stream.dict.get(b"Subtype").and_then(|o| o.as_name()).ok() == Some(b"Form")
                {
                    let form = stream.dict.get(b"Matrix").and_then(|o| o.as_array());
                    let mut inner = state.clone();
                    inner.ctm = mul(form.map_or(IDENTITY, |m| matrix(m)), state.ctm);
                    let data = stream
                        .decompressed_content()
                        .unwrap_or_else(|_| stream.content.clone());
                    let resources = sub_dict(doc, &stream.dict, b"Resources")
                        .cloned()
                        .unwrap_or_else(|| sources[index].resources.clone());
                    if let Some(child) = add_source(doc, sources, id, false, &data, resources) {
                        walk(doc, sources, glyphs, child, inner, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }
}

fn add_source(
    doc: &Document,
    sources: &mut Vec<Source>,
    id: ObjectId,
    is_page: bool,
    data: &[u8],
    resources: Dictionary,
) -> Option<usize> {
    // A form drawn twice is only edited once.
    if sources.iter().any(|s| s.id == id) {
        return None;
    }
    let ops = Content::decode(data).ok()?.operations;
    let fonts = sub_dict(doc, &resources, b"Font")
        .into_iter()
        .flat_map(|d| d.iter())
        .filter_map(|(name, o)| {
            let dict = resolve(doc, o)?.as_dict().ok()?;
            Some((name.clone(), PdfFont::read(doc, dict)))
        })
        .collect();
    sources.push(Source {
        id,
        is_page,
        ops,
        resources,
        fonts,
    });
    Some(sources.len() - 1)
}

/// Looks up a page attribute that may be inherited from a parent node.
fn inherited<'a>(doc: &'a Document, mut id: ObjectId, key: &[u8]) -> Option<&'a Object> {
    loop {
        let dict = doc.get_dictionary(id).ok()?;
        if let Ok(value) = dict.get(key) {
            return resolve(doc, value);
        }
        id = dict.get(b"Parent").ok()?.as_reference().ok()?;
    }
}

// ------------------------------------------------------------------- replacement

/// What to draw instead of a placeholder's first glyph.
struct Insert {
    value: String,
    codes: Vec<u16>,
    /// `None` keeps the template's own font.
    new_font: Option<String>,
    size: f32,
}

#[derive(Default)]
struct Edit {
    dx: f32,
    remove: bool,
    insert: Option<Insert>,
}

/// Fills one copy of the template.
pub fn fill(
    doc: &mut Document,
    record: &HashMap<String, String>,
    downloads: &mut HashMap<String, Vec<u8>>,
    report_unused: bool,
) -> Result<(), String> {
    let mut found = HashSet::new();

    for page_id in doc.get_pages().into_values() {
        let media: Vec<f32> = inherited(doc, page_id, b"MediaBox")
            .and_then(|o| o.as_array().ok())
            .map(|a| numbers(a))
            .filter(|m| m.len() == 4)
            .ok_or("Page has no MediaBox")?;
        let (page_left, page_width) = (media[0], media[2] - media[0]);
        let resources = inherited(doc, page_id, b"Resources")
            .and_then(|o| o.as_dict().ok())
            .cloned()
            .unwrap_or_default();

        let mut sources = Vec::new();
        let mut glyphs = Vec::new();
        let data = doc.get_page_content(page_id);
        add_source(doc, &mut sources, page_id, true, &data, resources);
        if sources.is_empty() {
            return Err("Cannot parse page content".to_string());
        }
        let start = State {
            ctm: IDENTITY,
            font: Vec::new(),
            size: 0.0,
            char_space: 0.0,
            word_space: 0.0,
            scale: 1.0,
            leading: 0.0,
        };
        walk(doc, &mut sources, &mut glyphs, 0, start, 0);

        // Group glyphs into visual lines, top to bottom, left to right.
        let mut order: Vec<usize> = (0..glyphs.len()).collect();
        order.sort_by(|&a, &b| glyphs[b].y.total_cmp(&glyphs[a].y));
        let mut lines: Vec<Vec<usize>> = Vec::new();
        for i in order {
            match lines.last_mut() {
                Some(line) if (glyphs[line[0]].y - glyphs[i].y).abs() < 2.0 => line.push(i),
                _ => lines.push(vec![i]),
            }
        }

        let mut edits: HashMap<usize, Edit> = HashMap::new();

        for line in &mut lines {
            line.sort_by(|&a, &b| glyphs[a].x.total_cmp(&glyphs[b].x));

            let mut text = String::new();
            let mut owners = Vec::new(); // line position of each byte in `text`
            for (position, &i) in line.iter().enumerate() {
                let g = &glyphs[i];
                if let Some(t) = sources[g.source].fonts[&g.font].text.get(&g.code) {
                    text.push_str(t);
                    owners.extend(std::iter::repeat_n(position, t.len()));
                }
            }

            let mut matches: Vec<(usize, usize, &str)> = record
                .keys()
                .flat_map(|header| {
                    let placeholder = format!("{{{{{}}}}}", header);
                    text.match_indices(&placeholder)
                        .map(|(at, m)| (owners[at], owners[at + m.len() - 1], header.as_str()))
                        .collect::<Vec<_>>()
                })
                .collect();
            matches.sort();
            if matches.is_empty() {
                continue;
            }

            let mut delta = 0.0; // how far the rest of the line has moved
            let mut next = 0;
            for &(first, last, header) in &matches {
                for &i in &line[next..first] {
                    edits.entry(i).or_default().dx = delta;
                }
                found.insert(header);

                let value = record[header].trim();
                if value.is_empty() {
                    return Err(format!("{} is empty", header));
                }

                let g = &glyphs[line[first]];
                let end = &glyphs[line[last]];
                let old_width = end.x + end.advance - g.x;
                let template_font = &sources[g.source].fonts[&g.font];
                let page_scale = mul(g.tm, g.ctm)[0];

                // Prefer the template's own font; download only if a letter is missing.
                let (codes, new_font, units) = match template_font.encode(value) {
                    Some(codes) => {
                        let units = codes.iter().map(|&c| template_font.width(c)).sum::<f32>();
                        (codes, None, units)
                    }
                    None => {
                        let name = template_font.base_name.clone();
                        if !downloads.contains_key(&name) {
                            downloads.insert(name.clone(), font::load(&name)?);
                        }
                        let (codes, units) = measure(&downloads[&name], value)
                            .map_err(|e| format!("{}: {}", name, e))?;
                        (codes, Some(name), units)
                    }
                };
                let mut width = units / 1000.0 * g.size * page_scale;
                let mut size = g.size;

                // Alone on its line and mid-page means centred; otherwise left aligned.
                let others_blank = text.trim().len() == header.len() + 4;
                let middle = g.x + old_width / 2.0;
                let centred = others_blank
                    && (middle - (page_left + page_width / 2.0)).abs() < page_width * 0.05;

                if centred {
                    let max = old_width.max(page_width * MAX_WIDTH_RATIO);
                    if width > max {
                        size *= max / width;
                        width = max;
                    }
                }

                for &i in &line[first..=last] {
                    edits.entry(i).or_default().remove = true;
                }
                let edit = edits.entry(line[first]).or_default();
                edit.dx = if centred {
                    (old_width - width) / 2.0
                } else {
                    delta
                };
                edit.insert = Some(Insert {
                    value: value.to_string(),
                    codes,
                    new_font,
                    size,
                });

                if !centred {
                    delta += width - old_width;
                }
                next = last + 1;
            }
            for &i in &line[next..] {
                edits.entry(i).or_default().dx = delta;
            }

            if let Some(&i) = line.last()
                && glyphs[i].x + glyphs[i].advance + delta > page_left + page_width
            {
                println!("Warning: a line now runs off the page: {}", text);
            }
        }

        apply(doc, sources, &glyphs, &edits, downloads)?;
    }

    if found.is_empty() {
        return Err("No {{HEADER}} placeholders matching the CSV were found".to_string());
    }
    if report_unused {
        for header in record.keys() {
            if header != "FILENAME" && !found.contains(header.as_str()) {
                println!(
                    "Warning: {{{{{}}}}} is not in the PDF; column ignored",
                    header
                );
            }
        }
    }
    Ok(())
}

/// Glyph ids of `value` in `bytes`, and their total width in 1/1000 em.
fn measure(bytes: &[u8], value: &str) -> Result<(Vec<u16>, f32), String> {
    let face = ttf_parser::Face::parse(bytes, 0).map_err(|e| e.to_string())?;
    let mut total = 0.0;
    let mut codes = Vec::new();
    for c in value.chars() {
        let glyph = face.glyph_index(c);
        let glyph = glyph.ok_or_else(|| format!("font has no glyph for '{}'", c))?;
        total += f32::from(face.glyph_hor_advance(glyph).unwrap_or(0)) * 1000.0
            / f32::from(face.units_per_em());
        codes.push(glyph.0);
    }
    Ok((codes, total))
}

/// Rewrites the text blocks that contain edited glyphs.
fn apply(
    doc: &mut Document,
    mut sources: Vec<Source>,
    glyphs: &[Glyph],
    edits: &HashMap<usize, Edit>,
    downloads: &HashMap<String, Vec<u8>>,
) -> Result<(), String> {
    for (index, source) in sources.iter_mut().enumerate() {
        let mut by_op: HashMap<usize, Vec<usize>> = HashMap::new();
        for (i, g) in glyphs.iter().enumerate().filter(|(_, g)| g.source == index) {
            by_op.entry(g.op).or_default().push(i);
        }
        let edited: HashSet<usize> = edits
            .keys()
            .filter(|&&i| glyphs[i].source == index)
            .map(|&i| glyphs[i].op)
            .collect();
        if edited.is_empty() {
            continue;
        }

        // Ranges of BT..ET blocks that need rewriting.
        let mut blocks = Vec::new();
        let mut begin = 0;
        for (i, op) in source.ops.iter().enumerate() {
            match op.operator.as_str() {
                "BT" => begin = i,
                "ET" if (begin..i).any(|j| edited.contains(&j)) => blocks.push(begin..i),
                _ => {}
            }
        }

        // New fonts needed by this stream, added to its resources.
        let names: BTreeMap<&str, Vec<(u16, char)>> = edits
            .iter()
            .filter(|(i, _)| glyphs[**i].source == index)
            .filter_map(|(_, e)| e.insert.as_ref())
            .filter_map(|ins| Some((ins.new_font.as_deref()?, ins)))
            .fold(BTreeMap::new(), |mut map, (name, ins)| {
                let pairs = ins.codes.iter().copied().zip(ins.value.chars());
                map.entry(name).or_default().extend(pairs);
                map
            });
        let mut resource_names = HashMap::new();
        if !names.is_empty() {
            let mut fonts = sub_dict(doc, &source.resources, b"Font")
                .cloned()
                .unwrap_or_default();
            for (n, (name, used)) in names.into_iter().enumerate() {
                let key = format!("Gen{}", n);
                let id = embed(doc, name, &downloads[name], &used)?;
                fonts.set(key.as_str(), id);
                resource_names.insert(name.to_string(), key);
            }
            source.resources.set("Font", fonts);
        }

        let mut ops = Vec::with_capacity(source.ops.len());
        for (i, op) in source.ops.iter().enumerate() {
            if !blocks.iter().any(|b| b.contains(&i)) {
                ops.push(op.clone());
                continue;
            }
            match op.operator.as_str() {
                // Every glyph gets an absolute position, so these are not needed.
                "Td" | "TD" | "T*" | "Tm" => {}
                "Tj" | "TJ" | "'" | "\"" => {
                    for &g in by_op.get(&i).into_iter().flatten() {
                        draw(&mut ops, &glyphs[g], edits.get(&g), source, &resource_names);
                    }
                }
                _ => ops.push(op.clone()),
            }
        }

        let data = Content { operations: ops }
            .encode()
            .map_err(|e| e.to_string())?;

        if source.is_page {
            let id = doc.add_object(Stream::new(dictionary! {}, data));
            let page = doc
                .get_object_mut(source.id)
                .and_then(|o| o.as_dict_mut())
                .map_err(|e| e.to_string())?;
            page.set("Contents", id);
            page.set("Resources", source.resources.clone());
        } else {
            let stream = doc
                .get_object_mut(source.id)
                .and_then(|o| o.as_stream_mut())
                .map_err(|e| e.to_string())?;
            stream.dict.remove(b"Filter");
            stream.dict.remove(b"DecodeParms");
            stream.dict.set("Resources", source.resources.clone());
            stream.set_content(data);
        }
    }
    Ok(())
}

fn draw(
    ops: &mut Vec<Operation>,
    g: &Glyph,
    edit: Option<&Edit>,
    source: &Source,
    resource_names: &HashMap<String, String>,
) {
    // Page-space offset converted to this stream's units.
    let dx = edit
        .filter(|e| e.dx != 0.0)
        .map_or(0.0, |e| e.dx / g.ctm[0]);
    let tm = mul(g.tm, shift(dx, 0.0));
    let place = Operation::new("Tm", tm.iter().map(|&v| Object::Real(v.into())).collect());
    let two_byte = source.fonts[&g.font].two_byte;
    let show = |codes: &[u16], two_byte: bool| {
        let bytes = codes
            .iter()
            .flat_map(|&c| {
                let [high, low] = c.to_be_bytes();
                if two_byte { vec![high, low] } else { vec![low] }
            })
            .collect();
        let text = Object::String(bytes, lopdf::StringFormat::Hexadecimal);
        Operation::new("Tj", vec![text])
    };
    let select = |name: &[u8], size: f32| {
        Operation::new(
            "Tf",
            vec![Object::Name(name.to_vec()), Object::Real(size.into())],
        )
    };

    if let Some(ins) = edit.and_then(|e| e.insert.as_ref()) {
        let (font, two_byte) = match &ins.new_font {
            Some(name) => (resource_names[name].as_bytes(), true),
            None => (g.font.as_slice(), two_byte),
        };
        ops.extend([
            select(font, ins.size),
            place,
            show(&ins.codes, two_byte),
            select(&g.font, g.size), // restore for the glyphs that follow
        ]);
    } else if !edit.is_some_and(|e| e.remove) {
        ops.extend([place, show(&[g.code], two_byte)]);
    }
}

/// Embeds a TrueType font so any of its glyphs can be drawn by glyph id.
fn embed(
    doc: &mut Document,
    name: &str,
    bytes: &[u8],
    used: &[(u16, char)],
) -> Result<ObjectId, String> {
    let face = ttf_parser::Face::parse(bytes, 0).map_err(|e| e.to_string())?;
    let scale = 1000.0 / f32::from(face.units_per_em());
    let to_pdf = |v: i16| Object::Integer((f32::from(v) * scale) as i64);
    let glyphs: BTreeMap<u16, char> = used.iter().copied().collect();

    let widths: Vec<Object> = glyphs
        .keys()
        .flat_map(|&g| {
            let advance = face.glyph_hor_advance(ttf_parser::GlyphId(g));
            let width = f32::from(advance.unwrap_or(0)) * scale;
            [
                Object::Integer(g.into()),
                vec![Object::Real(width.into())].into(),
            ]
        })
        .collect();

    let mappings: String = glyphs
        .iter()
        .map(|(g, c)| {
            let mut units = [0; 2];
            let hex: String = c
                .encode_utf16(&mut units)
                .iter()
                .map(|u| format!("{:04X}", u))
                .collect();
            format!("1 beginbfchar <{:04X}> <{}> endbfchar\n", g, hex)
        })
        .collect();
    let cmap = format!(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
         /CMapName /Custom def /CMapType 2 def\n\
         1 begincodespacerange <0000> <FFFF> endcodespacerange\n\
         {mappings}endcmap CMapName currentdict /CMap defineresource pop end end"
    );

    let b = face.global_bounding_box();
    let file = doc.add_object(Stream::new(
        dictionary! { "Length1" => bytes.len() as i64 },
        bytes.to_vec(),
    ));
    let descriptor = doc.add_object(dictionary! {
        "Type" => "FontDescriptor",
        "FontName" => name,
        "Flags" => 32,
        "FontBBox" => vec![to_pdf(b.x_min), to_pdf(b.y_min), to_pdf(b.x_max), to_pdf(b.y_max)],
        "ItalicAngle" => 0,
        "Ascent" => to_pdf(face.ascender()),
        "Descent" => to_pdf(face.descender()),
        "CapHeight" => to_pdf(face.capital_height().unwrap_or(face.ascender())),
        "StemV" => 80,
        "FontFile2" => file,
    });
    let descendant = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "CIDFontType2",
        "BaseFont" => name,
        "CIDSystemInfo" => dictionary! {
            "Registry" => Object::string_literal("Adobe"),
            "Ordering" => Object::string_literal("Identity"),
            "Supplement" => 0,
        },
        "FontDescriptor" => descriptor,
        "CIDToGIDMap" => "Identity",
        "W" => widths,
    });
    let to_unicode = doc.add_object(Stream::new(dictionary! {}, cmap.into_bytes()));
    Ok(doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type0",
        "BaseFont" => name,
        "Encoding" => "Identity-H",
        "DescendantFonts" => vec![Object::Reference(descendant)],
        "ToUnicode" => to_unicode,
    }))
}