//! A one-page PDF built solely from the visible bitmap and its physical size.
use flate2::{Compression, write::ZlibEncoder};
use std::io::{self, Write};

// Allow room for incompressible data and PDF framing above the 2560² RGB limit.
const LIMIT: usize = 20 << 20;

struct Pdf(Vec<u8>);

impl Write for Pdf {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > LIMIT - self.0.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let needed = self.0.len() + bytes.len();
        if needed > self.0.capacity() {
            let size = needed.max(self.0.capacity() * 2).clamp(1024, LIMIT);
            self.0.try_reserve_exact(size - self.0.len()).map_err(|_| io::ErrorKind::OutOfMemory)?;
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

fn image(out: &mut Pdf, bgra: &[u8], width: usize) -> io::Result<()> {
    let mut encoder = ZlibEncoder::new(out, Compression::fast());
    let mut row = Vec::with_capacity(width * 3);
    for line in bgra.chunks_exact(width * 4) {
        row.clear();
        for &[b, g, r, a] in line.as_chunks::<4>().0 {
            // PDFium's straight alpha over white. Transparent pixels retain no source colour.
            let white = |c: u8| 255 - ((u16::from(255 - c) * u16::from(a) + 127) / 255) as u8;
            row.extend_from_slice(&[white(r), white(g), white(b)]);
        }
        encoder.write_all(&row)?;
    }
    encoder.finish()?;
    Ok(())
}

pub(super) fn valid_size(points: [f32; 2]) -> bool {
    points.iter().all(|n| (1.0..=14_400.0).contains(n))
}

pub(super) fn blob(bgra: &[u8], width: u32, height: u32, points: [f32; 2]) -> Option<web_sys::Blob> {
    let pdf = encode(bgra, width, height, points)?;
    let options = web_sys::BlobPropertyBag::new();
    options.set_type("application/pdf");
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(pdf.as_slice()));
    web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &options).ok()
}

fn encode(
    bgra: &[u8],
    width: u32,
    height: u32,
    points: [f32; 2],
) -> Option<Vec<u8>> {
    if width.min(height) == 0 || width.max(height) > 2560 || !valid_size(points) {
        return None;
    }
    if bgra.len() != (width * height * 4) as usize { return None; }

    let [w, h] = points;
    let paint = format!("q {w} 0 0 {h} 0 0 cm /Im Do Q");
    let mut out = Pdf(Vec::new());
    out.write_all(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n").ok()?;
    let catalog = out.0.len();
    out.write_all(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n").ok()?;
    let pages = out.0.len();
    out.write_all(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n").ok()?;
    let page = out.0.len();
    writeln!(out, "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}]").ok()?;
    out.write_all(b"/Resources << /XObject << /Im 5 0 R >> >> /Contents 4 0 R >>\nendobj\n").ok()?;
    let content = out.0.len();
    writeln!(out, "4 0 obj\n<< /Length {} >>\nstream\n{paint}\nendstream\nendobj", paint.len()).ok()?;
    let bitmap = out.0.len();
    writeln!(out, "5 0 obj\n<< /Type /XObject /Subtype /Image /Width {width} /Height {height}").ok()?;
    out.write_all(b"/ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length ").ok()?;
    // Fill in the length after streaming the compressed rows directly into the PDF.
    let length = out.0.len();
    out.write_all(b"         >>\nstream\n").ok()?;
    let start = out.0.len();
    image(&mut out, bgra, width as usize).ok()?;
    let size = out.0.len() - start;
    write!(&mut out.0[length..length + 8], "{size}").ok()?;
    out.write_all(b"\nendstream\nendobj\n").ok()?;

    let xref = out.0.len();
    out.write_all(b"xref\n0 6\n0000000000 65535 f \n").ok()?;
    for offset in [catalog, pages, page, content, bitmap] {
        writeln!(out, "{offset:010} 00000 n ").ok()?;
    }
    writeln!(out, "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF").ok()?;
    Some(out.0)
}
