use liteparse::{LiteParse, LiteParseConfig, OutputFormat, types::PdfInput};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{ReadableStream, ReadableStreamDefaultReader};

const UNREADABLE: &str = "This PDF could not be read.";
const MEMORY: &str = "Not enough memory to read this PDF.";

async fn cancel(reader: &ReadableStreamDefaultReader, message: &str) -> JsError {
    let _ = JsFuture::from(reader.cancel()).await;
    JsError::new(message)
}

async fn collect(stream: ReadableStream, expected_bytes: u32) -> Result<Vec<u8>, JsError> {
    if stream.locked() {
        return Err(JsError::new("This PDF is already being read."));
    }
    let reader: ReadableStreamDefaultReader = stream
        .get_reader()
        .dyn_into()
        .map_err(|_| JsError::new(UNREADABLE))?;
    let expected = expected_bytes as usize;
    let mut bytes = Vec::new();
    if expected != 0 && bytes.try_reserve_exact(expected).is_err() {
        return Err(cancel(&reader, MEMORY).await);
    }
    loop {
        let part = match JsFuture::from(reader.read()).await {
            Ok(part) => part,
            Err(_) => return Err(cancel(&reader, UNREADABLE).await),
        };
        if js_sys::Reflect::get(&part, &"done".into()).ok().is_some_and(|done| done.is_truthy()) {
            break;
        }
        let Some(chunk) = js_sys::Reflect::get(&part, &"value".into())
            .ok()
            .and_then(|value| value.dyn_into::<js_sys::Uint8Array>().ok())
        else {
            return Err(cancel(&reader, UNREADABLE).await);
        };
        let start = bytes.len();
        let Some(end) = start.checked_add(chunk.length() as usize) else {
            return Err(cancel(&reader, MEMORY).await);
        };
        if expected != 0 && end > expected {
            return Err(cancel(&reader, "The PDF length did not match the file.").await);
        }
        if bytes.try_reserve(end - start).is_err() {
            return Err(cancel(&reader, MEMORY).await);
        }
        bytes.resize(end, 0);
        chunk.copy_to(&mut bytes[start..]);
    }
    if expected != 0 && bytes.len() != expected {
        return Err(JsError::new("The PDF length did not match the file."));
    }
    Ok(bytes)
}

/// Reads the PDF in `stream`, at most `max_pages` pages, to its markdown.
/// `expected_bytes` is the trusted file size, or 0 when unknown.
#[wasm_bindgen]
pub async fn pdf_read(
    stream: ReadableStream,
    expected_bytes: u32,
    max_pages: u32,
) -> Result<String, JsError> {
    let bytes = collect(stream, expected_bytes).await?;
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
    Ok(super::joined(read.pages.iter().map(|page| page.markdown.as_str())))
}
