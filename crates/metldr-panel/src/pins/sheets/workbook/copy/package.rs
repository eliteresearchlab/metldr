//! Splice one compressed payload. All other local records stay byte-identical.
use super::{BAD, Book, CompressionMethod, Cursor, LIMIT, MAX_INPUT, Result, ZipArchive};
use std::io::{Read, Write};
use zip::{ZipWriter, write::SimpleFileOptions};

pub(super) const PART: usize = 4 << 20;

struct Entry {
    header: usize,
    data: usize,
    end: usize,
    central: usize,
    method: CompressionMethod,
    descriptor: bool,
}

pub(super) struct Layout {
    entries: Vec<Entry>,
    target: usize,
    directory: usize,
}

impl Layout {
    pub(super) fn inspect(book: &mut Book<'_>, input: &[u8], path: &str) -> Result<Self> {
        let target = book.zip.index_for_name_raw(path.as_bytes()).ok_or(BAD)?;
        let directory = book.zip.by_index_data(0).map_err(|_| BAD)?.central_header_start() as usize;
        let mut entries = Vec::new();
        let (mut local, mut central) = (0, directory);
        for i in 0..book.zip.len() {
            let file = book.zip.by_index_raw(i).map_err(|_| BAD)?;
            let data = file.data_start().ok_or(BAD)? as usize;
            let end = data.checked_add(file.compressed_size() as usize).ok_or(BAD)?;
            let name = file.name_raw();
            // Only plain classic headers. No extras, entry comments, gaps or aliases.
            if file.size() > PART as u64
                || file.header_start() != local as u64
                || file.central_header_start() != central as u64
                || end > directory
                || data != local + 30 + name.len()
                || input.get(local + 6..local + 8).is_none_or(|f| f[0] & !14 != 0 || f[1] & !8 != 0)
                || input.get(central + 8..central + 10) != input.get(local + 6..local + 8)
                || input.get(local + 28..local + 30) != Some(&[0, 0])
                || input.get(central + 30..central + 36) != Some(&[0; 6])
                || input.get(local + 30..data) != Some(name)
                || (name == b"mimetype" && (local != 0 || file.compression() != CompressionMethod::Stored))
            {
                return Err(BAD);
            }
            let descriptor = input[local + 6] & 8 != 0;
            if descriptor
                && (input.get(end..end + 4) != Some(b"PK\x07\x08")
                    || input.get(end + 4..end + 16) != input.get(central + 16..central + 28)
                    || input.get(local + 14..local + 26) != Some(&[0; 12]))
            {
                return Err(BAD);
            }
            entries.push(Entry { header: local, data, end, central, method: file.compression(), descriptor });
            local = end + if descriptor { 16 } else { 0 };
            central += 46 + name.len();
        }
        if local != directory || central != input.len() - 22 {
            return Err(BAD);
        }
        Ok(Self { entries, target, directory })
    }

    pub(super) fn xml(&self, book: &mut Book<'_>) -> Result<String> {
        let mut bytes = String::new();
        book.zip
            .by_index(self.target)
            .map_err(|_| BAD)?
            .take(PART as u64 + 1)
            .read_to_string(&mut bytes)
            .map_err(|_| BAD)?;
        if bytes.len() > PART || bytes.contains("<!") {
            return Err(BAD);
        }
        Ok(bytes)
    }

    pub(super) fn splice(&self, source: &[u8], xml: &str) -> Result<Vec<u8>> {
        if xml.len() > PART {
            return Err(LIMIT);
        }
        let entry = &self.entries[self.target];
        // Let the existing ZIP codec compute the new CRC and compressed bytes.
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer.start_file("x", SimpleFileOptions::default().compression_method(entry.method)).map_err(|_| BAD)?;
        writer.write_all(xml.as_bytes()).map_err(|_| BAD)?;
        let mut temp = ZipArchive::new(writer.finish().map_err(|_| BAD)?).map_err(|_| BAD)?;
        let mut packed = temp.by_index_raw(0).map_err(|_| BAD)?;
        let removed = entry.end - entry.data;
        let added = packed.compressed_size() as usize;
        let size = source.len() - removed + added;
        if size > MAX_INPUT {
            return Err(LIMIT);
        }
        let mut output = Vec::with_capacity(size);
        output.extend_from_slice(&source[..entry.data]);
        packed.read_to_end(&mut output).map_err(|_| BAD)?;
        if output.len() != entry.data + added {
            return Err(BAD);
        }
        output.extend_from_slice(&source[entry.end..]);
        let shift = |pos: usize| pos - removed + added;
        let mut set = |pos: usize, value: u32| {
            output[pos..pos + 4].copy_from_slice(&value.to_le_bytes());
        };
        let record = if entry.descriptor { shift(entry.end) + 4 } else { entry.header + 14 };
        for offset in [record, shift(entry.central) + 16] {
            set(offset, packed.crc32());
            set(offset + 4, added as u32);
            set(offset + 8, xml.len() as u32);
        }
        for later in &self.entries[self.target + 1..] {
            set(shift(later.central) + 42, shift(later.header) as u32);
        }
        set(size - 6, shift(self.directory) as u32);
        Ok(output)
    }
}
