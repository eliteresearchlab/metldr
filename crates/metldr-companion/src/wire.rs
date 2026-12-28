use crate::model::{Request, valid_request_id};
use crate::{FRAME_MAX, Result, WIRE_VERSION};
use serde_json::Value;
use std::io::{Read, Write};
use zeroize::Zeroizing;

pub(crate) fn read_raw(reader: &mut impl Read, max: usize) -> Result<Option<Zeroizing<Vec<u8>>>> {
    let mut header = [0; 4];
    match reader.read(&mut header[..1])? {
        0 => return Ok(None),
        1 => (),
        _ => unreachable!(),
    }
    reader.read_exact(&mut header[1..])?;
    let size = u32::from_ne_bytes(header) as usize;
    if size == 0 || size > max || size > FRAME_MAX {
        return Err("invalid native frame length".into());
    }
    let mut bytes = Zeroizing::new(vec![0; size]);
    reader.read_exact(&mut bytes)?;
    Ok(Some(bytes))
}

pub(crate) fn read_frame(reader: &mut impl Read) -> Result<Option<Request>> {
    let Some(bytes) = read_raw(reader, FRAME_MAX)? else {
        return Ok(None);
    };
    decode_request(&bytes).map(Some)
}

pub(crate) fn decode_request(bytes: &[u8]) -> Result<Request> {
    let request: Request = serde_json::from_slice(bytes).map_err(|_| "invalid native request")?;
    if request.v != WIRE_VERSION {
        return Err(format!(
            "unsupported native wire version {}; expected {WIRE_VERSION}",
            request.v
        )
        .into());
    }
    if !valid_request_id(&request.request) {
        return Err("invalid native request envelope".into());
    }
    Ok(request)
}

pub(crate) fn write_raw(writer: &mut impl Write, bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() || bytes.len() > FRAME_MAX {
        return Err("outgoing native frame exceeds bound".into());
    }
    writer.write_all(&(bytes.len() as u32).to_ne_bytes())?;
    writer.write_all(bytes)?;
    writer.flush()?;
    Ok(())
}

pub(crate) fn json_len(value: &Value) -> serde_json::Result<usize> {
    struct Count(usize);
    impl Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer(&mut count, value)?;
    Ok(count.0)
}

/// Serializes `value` behind room for its length, so header and body leave in one `write`.
pub(crate) fn frame(value: &Value) -> Result<Vec<u8>> {
    let mut frame = Vec::with_capacity(4096);
    frame.extend_from_slice(&[0; 4]);
    serde_json::to_writer(&mut frame, value)?;
    seal(&mut frame)?;
    Ok(frame)
}

/// Fills in the length of a frame built by [`frame`].
fn seal(frame: &mut [u8]) -> Result<()> {
    let size = frame.len() - 4;
    if size == 0 || size > FRAME_MAX {
        return Err("outgoing native frame exceeds bound".into());
    }
    frame[..4].copy_from_slice(&(size as u32).to_ne_bytes());
    Ok(())
}

/// Writes a sealed frame with one `write_all` and flushes it.
pub(crate) fn write_sealed(writer: &mut impl Write, frame: &[u8]) -> Result<()> {
    writer.write_all(frame)?;
    writer.flush()?;
    Ok(())
}

/// Stands in for a secret while its message is serialized. The NUL bytes keep it apart from any
/// page text, which reaches the message only inside escaped script source.
pub(crate) const SECRET_SENTINEL: &str = "\u{0}metldr-secret\u{0}";

/// Serializes `value` with the one sentinel replaced by `secret`. Every buffer that holds the
/// secret is wiped when dropped.
pub(crate) fn secret_frame(value: &Value, secret: &str) -> Result<Zeroizing<Vec<u8>>> {
    let bytes = serde_json::to_vec(value)?;
    let marker = serde_json::to_vec(SECRET_SENTINEL)?;
    let mut found = memchr::memmem::find_iter(&bytes, &marker);
    let (Some(at), None) = (found.next(), found.next()) else {
        return Err("secret message must hold exactly one secret".into());
    };
    // Control characters are refused, so escaping at most doubles the secret: no reallocation
    // leaves an unwiped copy behind.
    let mut frame = Zeroizing::new(Vec::with_capacity(4 + bytes.len() + secret.len() * 2));
    frame.extend_from_slice(&[0; 4]);
    frame.extend_from_slice(&bytes[..at]);
    serde_json::to_writer(&mut *frame, secret)?;
    frame.extend_from_slice(&bytes[at + marker.len()..]);
    seal(&mut frame)?;
    Ok(frame)
}

pub(crate) fn write_frame(writer: &mut impl Write, value: &Value) -> Result<()> {
    write_sealed(writer, &frame(value)?)
}
