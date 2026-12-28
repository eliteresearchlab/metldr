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

/// Only a selected file supplies a size. A response's declared length can be
/// missing or describe compressed data. PDFium needs all decoded bytes.
#[wasm_bindgen]
pub async fn pdf_read(
    stream: ReadableStream,
    expected_bytes: f64,
    max_pages: u32,
) -> Result<String, JsError> {
    let reader = ReadableStreamDefaultReader::new(&stream).map_err(|_| JsError::new(UNREADABLE))?;
    let bytes = match collect(&reader, expected_bytes as usize).await {
        Ok(bytes) => bytes,
        Err(message) => {
            let _ = JsFuture::from(reader.cancel()).await;
            return Err(JsError::new(message));
        }
    };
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
        read.pages.iter().map(|page| page.markdown.as_str()),
    ))
}
