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

/// A dedicated worker owns one PDF. Ask for a page and a viewport edge, then wait
/// for the next request before drawing again. No form or document actions run.
#[wasm_bindgen]
pub async fn pdf_view(stream: ReadableStream, expected: f64, limit: u32, next: js_sys::Function) -> Result<(), JsValue> {
    use liteparse::stages::Library;
    use js_sys::{Array, Promise, Uint8Array};
    let bytes = input(stream, expected).await?;
    let library = Library::try_init().map_err(|_| UNREADABLE)?;
    // PDFium references this buffer until the document closes.
    let book = library.load_document_from_bytes(&bytes, None).map_err(|_| UNREADABLE)?;
    let pages = book.page_count();
    if pages < 1 { return Err(UNREADABLE.into()); }
    let mut last = JsValue::NULL;
    loop {
        let request = next.call2(&JsValue::NULL, &pages.into(), &last)?;
        drop(last);
        let request = JsFuture::from(Promise::resolve(&request)).await?;
        if request.is_null() { return Ok(()); }
        let request = request.dyn_into::<Array>()?;
        let number = request.get(0).as_f64().ok_or(UNREADABLE)?;
        let edge = request.get(1).as_f64().ok_or(UNREADABLE)?;
        if !(1.0..=(pages as f64).min(limit as f64)).contains(&number) || number.fract() != 0.0 ||
             !(1.0..=4096.0).contains(&edge) { return Err(UNREADABLE.into()); }
        let page = book.page(number as i32 - 1).map_err(|_| UNREADABLE)?;
        let width = page.width();
        let height = page.height();
        let unit = page.user_unit();
        if [width, height, unit].iter().any(|v| !v.is_finite() || *v <= 0.0) { return Err(UNREADABLE.into()); }
        let dpi = 72.0 * edge as f32 / width.max(height) / unit;
        let scale = dpi / 72.0 * unit;
        if !(1.0..=4097.0).contains(&(scale * width.max(height))) || (scale * width.min(height)).round() < 1.0 {
            return Err(UNREADABLE.into());
        }
        let frame = page.render(dpi).map_err(|_| UNREADABLE)?;
        let info = Array::of3(&number.into(), &frame.width().into(), &frame.height().into());
        // Transfer PDFium's packed BGRA bytes directly. Convert in place at the destination.
        if frame.stride() != frame.width() * 4 { return Err(UNREADABLE.into()); }
        info.push(&Uint8Array::from(frame.buffer()));
        let text = page.text().map(|text| text.get_text(0, text.char_count())).unwrap_or_default();
        info.push(&text.into());
        last = info.into();
    }
}
