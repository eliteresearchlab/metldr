//! Stored ZIP metadata for project exports: local headers and a central directory, without file bodies.
//! Callers validate paths and sizes, then interleave these headers with immutable file Blob parts.

const LOCAL: u32 = 0x0403_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const END: u32 = 0x0605_4b50;
const UTF8: u16 = 0x0800;
const UNIX_FILE: u16 = (3 << 8) | 20;
const FILE_ATTR: u32 = 0o100644 << 16;
const DATE: u16 = 0x0021; // 1980-01-01, a fixed valid DOS timestamp.

/// Returns each local file header in order, then the complete central directory and end record.
/// `files` yields `(path, size, crc32)`; file bodies are not passed or copied.
pub(crate) fn headers<'a>(
    files: impl IntoIterator<Item = (&'a str, u32, u32)>,
) -> Result<(Vec<Vec<u8>>, Vec<u8>), &'static str> {
    let files: Vec<_> = files.into_iter().collect();
    let count = u16::try_from(files.len()).map_err(|_| "There are too many files for this ZIP.")?;
    let mut local_size = 0u64;
    let mut central_size = 0u64;
    for &(path, size, _) in &files {
        let name_len = u16::try_from(path.len()).map_err(|_| "A file path is too long for this ZIP.")?;
        local_size = local_size
            .checked_add(30 + name_len as u64)
            .and_then(|n| n.checked_add(size as u64))
            .ok_or("The ZIP is too large.")?;
        central_size = central_size
            .checked_add(46 + name_len as u64)
            .ok_or("The ZIP is too large.")?;
    }
    let directory_offset = u32::try_from(local_size).map_err(|_| "The ZIP is too large.")?;
    let directory_size = u32::try_from(central_size).map_err(|_| "The ZIP is too large.")?;
    let total = local_size
        .checked_add(central_size)
        .and_then(|n| n.checked_add(22))
        .ok_or("The ZIP is too large.")?;
    u32::try_from(total).map_err(|_| "The ZIP is too large.")?;

    let mut local_headers = Vec::with_capacity(files.len());
    let mut central = Vec::with_capacity(central_size as usize + 22);
    let mut offset = 0u64;
    for &(path, size, crc) in &files {
        let name = path.as_bytes();
        let name_len = u16::try_from(name.len()).map_err(|_| "A file path is too long for this ZIP.")?;
        let local_offset = u32::try_from(offset).map_err(|_| "The ZIP is too large.")?;
        let mut header = Vec::with_capacity(30 + name.len());
        put32(&mut header, LOCAL);
        put16(&mut header, 20);
        put16(&mut header, UTF8);
        put16(&mut header, 0);
        put16(&mut header, 0);
        put16(&mut header, DATE);
        put32(&mut header, crc);
        put32(&mut header, size);
        put32(&mut header, size);
        put16(&mut header, name_len);
        put16(&mut header, 0);
        header.extend_from_slice(name);
        local_headers.push(header);

        put32(&mut central, CENTRAL);
        put16(&mut central, UNIX_FILE);
        put16(&mut central, 20);
        put16(&mut central, UTF8);
        put16(&mut central, 0);
        put16(&mut central, 0);
        put16(&mut central, DATE);
        put32(&mut central, crc);
        put32(&mut central, size);
        put32(&mut central, size);
        put16(&mut central, name_len);
        put16(&mut central, 0);
        put16(&mut central, 0);
        put16(&mut central, 0);
        put16(&mut central, 0);
        put32(&mut central, FILE_ATTR);
        put32(&mut central, local_offset);
        central.extend_from_slice(name);
        offset = offset
            .checked_add(30 + name.len() as u64)
            .and_then(|n| n.checked_add(size as u64))
            .ok_or("The ZIP is too large.")?;
    }
    debug_assert_eq!(offset, local_size);

    put32(&mut central, END);
    put16(&mut central, 0);
    put16(&mut central, 0);
    put16(&mut central, count);
    put16(&mut central, count);
    put32(&mut central, directory_size);
    put32(&mut central, directory_offset);
    put16(&mut central, 0);
    Ok((local_headers, central))
}

fn put16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_stored_utf8_headers_and_checks_limits() {
        let files = [("notes/a.md", 5, 0x3610_a686), ("😀.txt", 3, 0), ("empty", 0, 0)];
        let (local, central) = headers(files).unwrap();
        assert_eq!(local.iter().map(Vec::len).collect::<Vec<_>>(), [40, 38, 35]);
        assert_eq!(&local[0][..4], &LOCAL.to_le_bytes()[..]);
        assert_eq!(&local[0][6..8], &UTF8.to_le_bytes()[..]);
        assert_eq!(&central[42..46], &0u32.to_le_bytes()[..]);
        assert_eq!(&central[56 + 42..56 + 46], &45u32.to_le_bytes()[..]);
        assert_eq!(&central[central.len() - 22..central.len() - 18], &END.to_le_bytes()[..]);
        assert_eq!(&central[central.len() - 10..central.len() - 6], &161u32.to_le_bytes()[..]);
        assert_eq!(&central[central.len() - 6..central.len() - 2], &121u32.to_le_bytes()[..]);
        assert!(headers([("a", u32::MAX, 0)]).is_err());
        let long = "x".repeat(65_536);
        assert!(headers([(long.as_str(), 0, 0)]).is_err());
        assert!(headers(vec![("x", 0, 0); 65_536]).is_err());
    }
}
