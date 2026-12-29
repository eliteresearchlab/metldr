use liteparse::{LiteParse, LiteParseConfig, OutputFormat, types::PdfInput};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{ReadableStream, ReadableStreamDefaultReader};

const UNREADABLE: &str = "This PDF could not be read.";
const MEMORY: &str = "Not enough memory to read this PDF.";
const CHANGED: &str = "The PDF length did not match the file.";

async fn collect(
    reader: &ReadableStreamDefaultReader,
    expected: usize,
) -> Result<Vec<u8>, &'static str> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(expected).map_err(|_| MEMORY)?;
    loop {
        let part = JsFuture::from(reader.read())
            .await
            .map_err(|_| UNREADABLE)?;
        let field = |name: &str| js_sys::Reflect::get(&part, &name.into()).map_err(|_| UNREADABLE);
        if field("done")?.is_truthy() {
            break;
        }
        let chunk = field("value")?
            .dyn_into::<js_sys::Uint8Array>()
            .map_err(|_| UNREADABLE)?;
        let start = bytes.len();
        let count = chunk.length() as usize;
        if expected != 0 && count > expected - start {
            return Err(CHANGED);
        }
        bytes.try_reserve(count).map_err(|_| MEMORY)?;
        bytes.resize(start + count, 0);
        chunk.copy_to(&mut bytes[start..]);
    }
    if expected != 0 && bytes.len() != expected {
        return Err(CHANGED);
    }
    Ok(bytes)
}

async fn input(stream: ReadableStream, expected_bytes: f64) -> Result<Vec<u8>, JsError> {
    let reader = ReadableStreamDefaultReader::new(&stream).map_err(|_| JsError::new(UNREADABLE))?;
    match collect(&reader, expected_bytes as usize).await {
        Ok(bytes) => Ok(bytes),
        Err(message) => {
            let _ = JsFuture::from(reader.cancel()).await;
            Err(JsError::new(message))
        }
    }
}

/// Only a selected file supplies a size. A response's declared length can be
/// missing or describe compressed data. PDFium needs all decoded bytes.
#[wasm_bindgen]
pub async fn pdf_read(
    stream: ReadableStream,
    expected_bytes: f64,
    max_pages: u32,
) -> Result<String, JsError> {
    let bytes = input(stream, expected_bytes).await?;
    let config = LiteParseConfig {
        output_format: OutputFormat::Markdown,
        max_pages: max_pages.max(1) as usize,
        ocr_enabled: false,
        quiet: true,
        ..LiteParseConfig::default()
    };
    let read = LiteParse::new(config)
        .parse_input(PdfInput::Bytes(bytes))
        .await
        .map_err(|error| JsError::new(&format!("This PDF could not be read: {error}")))?;
    Ok(super::joined(
        read.text,
        read.pages.iter().map(|page| (page.text.as_str(), page.markdown.as_str())),
    ))
}

// Match PDFium's rounding and reject a degenerate page before it allocates the bitmap.
fn preview_dpi(width: f32, height: f32, unit: f32, edge: f32) -> Result<f32, JsValue> {
    if [width, height, unit].iter().any(|v| !v.is_finite() || *v <= 0.0) {
        return Err(UNREADABLE.into());
    }
    let dpi = 72.0 * edge / width.max(height) / unit;
    let scale = dpi / 72.0 * unit;
    let fits = |points: f32| (1.0..=edge).contains(&(scale * points).round());
    if fits(width) && fits(height) { Ok(dpi) } else { Err(UNREADABLE.into()) }
}

/// Rune streams a single texture without mipmaps. Average whole blocks before
/// transfer so small text keeps its thin strokes when the panel is narrow.
fn screen(frame: &[u8], width: usize, height: usize, display: usize) -> (usize, usize, js_sys::Uint8Array) {
    let step = width.checked_div(display).unwrap_or(1).min(8);
    if step < 2 { return (width, height, js_sys::Uint8Array::from(frame)); }
    let (w, h) = (width.div_ceil(step), height.div_ceil(step));
    let pixel_count = w * h;
    let pixels = js_sys::Uint8Array::new_with_length((pixel_count * 4) as u32);
    // Keep only whole rows in Wasm. The transferred array owns the full preview.
    let mut strip = [[0u8; 4]; 16 * 1024];
    let mut used = 0;
    let mut offset = 0;
    let stride = width * 4;
    for rows in frame.chunks(stride * step) {
        for x in (0..width).step_by(step) {
            let end = (x + step).min(width);
            let count = ((end - x) * (rows.len() / stride)) as u16;
            let mut sum = [count / 2; 4];
            for row in rows.chunks_exact(stride) {
                for pixel in row[x * 4..end * 4].as_chunks::<4>().0 {
                    for i in 0..4 { sum[i] += u16::from(pixel[i]); }
                }
            }
            strip[used] = sum.map(|n| (n / count) as u8);
            used += 1;
        }
        let end = offset + used;
        if used + w > strip.len() || end == pixel_count {
            pixels.subarray((4 * offset) as u32, (4 * end) as u32).copy_from(strip[..used].as_flattened());
            offset = end;
            used = 0;
        }
    }
    (w, h, pixels)
}

/// A dedicated worker owns one PDF. Ask for a page and a viewport edge, then wait
/// for the next request before drawing again. No form or document actions run.
#[wasm_bindgen]
pub async fn pdf_view(stream: ReadableStream, expected: f64, limit: u32, next: js_sys::Function) -> Result<(), JsValue> {
    use liteparse::stages::Library;
    use js_sys::{Array, Promise};
    use super::page_export;
    let bytes = input(stream, expected).await?;
    let library = Library::try_init().map_err(|_| UNREADABLE)?;
    // PDFium references this buffer until the document closes.
    let book = library.load_document_from_bytes(&bytes, None).map_err(|_| UNREADABLE)?;
    let pages = book.page_count();
    if pages < 1 { return Err(UNREADABLE.into()); }
    // Keep protected documents inside the viewer.
    let unprotected = book.security_handler_revision() == -1;
    let allowed = 1.0..=f64::from(pages).min(f64::from(limit));
    let mut last = JsValue::NULL;
    loop {
        let request = next.call2(&JsValue::NULL, &pages.into(), &last)?;
        drop(last);
        let request = JsFuture::from(Promise::resolve(&request)).await?;
        if request.is_null() { return Ok(()); }
        let request = request.dyn_into::<Array>()?;
        let number = request.get(0).as_f64().ok_or(UNREADABLE)?;
        let edge = request.get(1).as_f64().ok_or(UNREADABLE)?;
        let print = request.get(2).as_bool().unwrap_or(false);
        if !allowed.contains(&number) || number.fract() != 0.0 || !(1.0..=4096.0).contains(&edge) {
            return Err(UNREADABLE.into());
        }
        let page = book.page(number as i32 - 1).map_err(|_| UNREADABLE)?;
        let unit = page.user_unit();
        let points = [page.width() * unit, page.height() * unit];
        let printable = unprotected && page_export::valid_size(points);
        if print && !printable { return Err(UNREADABLE.into()); }
        let dpi = preview_dpi(page.width(), page.height(), unit, edge as f32)?;
        let frame = page.render(dpi).map_err(|_| UNREADABLE)?;
        if frame.stride() != frame.width() * 4 { return Err(UNREADABLE.into()); }
        let display = request.get(3).as_f64().unwrap_or_default() as usize;
        let (width, height) = (frame.width() as u32, frame.height() as u32);
        let (w, h, pixels) = screen(frame.buffer(), width as usize, height as usize, display);
        let info = Array::of3(&number.into(), &w.into(), &h.into());
        info.push(&pixels);
        let text = page.text().map(|text| text.get_text(0, text.char_count())).unwrap_or_default();
        info.push(&text.into());
        info.push(&printable.into());
        if print {
            let copy = page_export::blob(frame.buffer(), width, height, points).ok_or(UNREADABLE)?;
            info.push(&copy);
        }
        last = info.into();
    }
}
