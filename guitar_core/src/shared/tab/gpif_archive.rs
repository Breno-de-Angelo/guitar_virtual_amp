//! In-memory GPIF containers: GP7/8 ZIP archives and GP6 BCFS sector images.

use std::io::{Cursor, Read};

use super::import::TabFormat;
use crate::shared::i18n::tr;
use crate::trf;

pub(super) struct Contents {
    pub(super) xml: String,
    pub(super) backing_audio: Option<Vec<u8>>,
}

const SECTOR: usize = 0x1000;
// Never reserve a buffer based solely on an archive header. MP3s get a
// separate budget: a long recording can dwarf even a large score.
const MAX_SCORE: usize = 64 << 20;
const MAX_AUDIO: usize = 256 << 20;

pub(super) fn read(data: &[u8], format: TabFormat) -> Result<Contents, String> {
    match format {
        TabFormat::Gp => read_zip(data),
        TabFormat::Gpx => {
            let bytes = if let Some(packed) = data.strip_prefix(b"BCFZ") {
                bcfs_score(&unpack(packed)?)?
            } else {
                bcfs_score(data)?
            };
            Ok(Contents {
                xml: score_text(bytes)?,
                backing_audio: None,
            })
        }
        _ => Err(tr("Not a GPIF archive", "Não é um arquivo GPIF").into()),
    }
}

fn score_text(bytes: Vec<u8>) -> Result<String, String> {
    String::from_utf8(bytes).map_err(|e| {
        trf!(
            "Invalid UTF-8 in score.gpif: {e}",
            "UTF-8 inválido em score.gpif: {e}"
        )
    })
}

fn read_zip(data: &[u8]) -> Result<Contents, String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(data))
        .map_err(|e| trf!("Invalid GP archive: {e}", "Arquivo GP inválido: {e}"))?;
    let score = zip.by_name("Content/score.gpif").map_err(|e| {
        trf!(
            "Cannot open Content/score.gpif: {e}",
            "Não foi possível abrir Content/score.gpif: {e}"
        )
    })?;
    let xml = score_text(zip_bytes(score, MAX_SCORE)?)?;
    // Match guitarpro: archive order, case-sensitive .mp3. A bad optional
    // recording must not keep the user from opening the score.
    let mut backing_audio = None;
    for i in 0..zip.len() {
        let is_mp3 = zip
            .name_for_index(i)
            .and_then(Result::ok)
            .is_some_and(|n| n.starts_with("Content/Assets/") && n.ends_with(".mp3"));
        if is_mp3 && let Ok(file) = zip.by_index(i) {
            // A long, already-compressed MP3 can legitimately exceed the
            // usual audio budget; bound it against the input we actually hold.
            let limit = MAX_AUDIO.max(data.len().saturating_mul(2));
            backing_audio = zip_bytes(file, limit).ok();
            break;
        }
    }
    Ok(Contents { xml, backing_audio })
}

fn zip_bytes(file: zip::read::ZipFile<'_, Cursor<&[u8]>>, limit: usize) -> Result<Vec<u8>, String> {
    let size = file.size();
    if size > limit as u64 {
        return Err(tr(
            "GP entry is too large",
            "Entrada do arquivo GP grande demais",
        )
        .into());
    }
    let mut bytes = Vec::new();
    // Read through EOF (including CRC validation), even for size zero; don't
    // let a false small size turn into an unbounded read_to_end.
    file.take(size + 1).read_to_end(&mut bytes).map_err(|e| {
        trf!(
            "Cannot read GP entry: {e}",
            "Não foi possível ler a entrada do arquivo GP: {e}"
        )
    })?;
    if bytes.len() as u64 != size {
        return Err(tr(
            "Invalid GP entry size",
            "Tamanho inválido na entrada do arquivo GP",
        )
        .into());
    }
    Ok(bytes)
}

fn bad_gpx() -> String {
    tr(
        "Invalid or truncated GPX archive",
        "Arquivo GPX inválido ou incompleto",
    )
    .into()
}

fn word(bytes: &[u8; 4]) -> usize {
    u32::from_le_bytes(*bytes) as usize
}

fn bcfs_score(image: &[u8]) -> Result<Vec<u8>, String> {
    let disk = image.strip_prefix(b"BCFS").ok_or_else(bad_gpx)?;
    for entry in disk.chunks(SECTOR).skip(1) {
        if entry.first_chunk() != Some(&2u32.to_le_bytes()) {
            continue;
        }
        let name = entry.get(4..4 + 127).ok_or_else(bad_gpx)?;
        if name.split(|&b| b == 0).next() != Some(b"score.gpif") {
            continue;
        }
        let table = entry.get(0x94..).ok_or_else(bad_gpx)?.as_chunks::<4>().0;
        let size = word(entry[0x8c..].first_chunk().ok_or_else(bad_gpx)?);
        let blocks = table.get(..size.div_ceil(SECTOR)).ok_or_else(bad_gpx)?;
        let mut bytes = Vec::new();
        for pointer in blocks {
            let index = word(pointer);
            if index == 0 {
                // premature table terminator
                return Err(bad_gpx());
            }
            let start = index.checked_mul(SECTOR).ok_or_else(bad_gpx)?;
            let count = SECTOR.min(size - bytes.len());
            let block = disk
                .get(start..)
                .and_then(|b| b.get(..count))
                .ok_or_else(bad_gpx)?;
            bytes.extend_from_slice(block);
        }
        return Ok(bytes);
    }
    Err(tr(
        "GPX is missing score.gpif",
        "score.gpif não encontrado no arquivo GPX",
    )
    .into())
}

struct Bits<'a> {
    bytes: &'a [u8],
    used: u8,
}

impl Bits<'_> {
    // Bits arrive high bit first within each byte. Lengths and distances,
    // unlike literals and the four-bit width field, have their low bit first.
    fn read(&mut self, count: usize, reversed: bool) -> Result<usize, String> {
        let mut value = 0;
        for i in 0..count {
            let bit = (self.bytes.first().ok_or_else(bad_gpx)? >> (7 - self.used)) & 1;
            value |= (bit as usize) << if reversed { i } else { count - 1 - i };
            self.used += 1;
            if self.used == 8 {
                self.bytes = &self.bytes[1..];
                self.used = 0;
            }
        }
        Ok(value)
    }
}

fn unpack(packed: &[u8]) -> Result<Vec<u8>, String> {
    let (header, bytes) = packed.split_first_chunk().ok_or_else(bad_gpx)?;
    let expected = word(header);
    if expected > MAX_SCORE {
        return Err(tr("GPX archive is too large", "Arquivo GPX grande demais").into());
    }
    let mut bits = Bits { bytes, used: 0 };
    let mut out = Vec::new();
    while out.len() < expected {
        let remaining = expected - out.len();
        if bits.read(1, false)? == 0 {
            let count = bits.read(2, true)?.min(remaining);
            for _ in 0..count {
                match bits.read(8, false) {
                    Ok(b) => out.push(b as u8),
                    // Real GP6 writers sometimes omit bits of the last padding
                    // byte. Keep only complete bytes; BCFS still checks every
                    // byte referenced by the score, even in the last sector.
                    Err(_) if out.len() + 1 == expected => return Ok(out),
                    Err(e) => return Err(e),
                }
            }
        } else {
            let width = bits.read(4, false)?;
            let offset = bits.read(width, true)?;
            let count = bits.read(width, true)?.min(remaining);
            if offset == 0 || offset > out.len() {
                return Err(bad_gpx());
            }
            // Recompute the source on each byte: a run may overlap itself.
            for _ in 0..count {
                out.push(out[out.len() - offset]);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use guitarpro::io::gpx::{compress_bcfz, pack_bcfs};
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    const SCORE: &str = "Content/score.gpif";
    const XML: &[u8] = b"<GPIF/>";

    fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for &(name, bytes) in files {
            let method = if name == SCORE {
                zip::CompressionMethod::Deflated
            } else {
                zip::CompressionMethod::Stored
            };
            zip.start_file(
                name,
                SimpleFileOptions::default().compression_method(method),
            )
            .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn gp_uses_first_mp3_in_archive_order_among_mixed_assets() {
        let zip = zip_of(&[
            ("elsewhere/music.mp3", b"no"),
            ("Content/Assets/cover.png", b"no"),
            ("Content/Assets/other.MP3", b"no"),
            ("Content/Assets/z.mp3", b"\xff\xfbfirst"),
            (SCORE, XML),
            ("Content/Assets/a.mp3", b"second"),
        ]);
        let contents = read(&zip, TabFormat::Gp).unwrap();
        assert_eq!(contents.xml.as_bytes(), XML);
        assert_eq!(
            contents.backing_audio.as_deref(),
            Some(b"\xff\xfbfirst".as_slice())
        );
        let plain = read(&zip_of(&[(SCORE, XML)]), TabFormat::Gp).unwrap();
        assert!(plain.backing_audio.is_none());
    }

    #[test]
    fn unreadable_audio_does_not_hide_the_score() {
        let audio = b"synthetic audio payload";
        let mut zip = zip_of(&[(SCORE, XML), ("Content/Assets/song.mp3", audio)]);
        let start = zip.windows(audio.len()).position(|w| w == audio).unwrap();
        zip[start] ^= 1; // stored entry, now with the wrong CRC
        let contents = read(&zip, TabFormat::Gp).unwrap();
        assert_eq!(contents.xml.as_bytes(), XML);
        assert!(contents.backing_audio.is_none());
    }

    #[test]
    fn gp_rejects_missing_truncated_or_non_utf8_score() {
        assert!(read(&zip_of(&[("score.gpif", XML)]), TabFormat::Gp).is_err());
        assert!(read(&zip_of(&[(SCORE, b"\xff")]), TabFormat::Gp).is_err());
        let zip = zip_of(&[(SCORE, XML)]);
        assert!(read(&zip[..zip.len() / 2], TabFormat::Gp).is_err());
        let mut archive = zip::ZipArchive::new(Cursor::new(zip.as_slice())).unwrap();
        assert!(zip_bytes(archive.by_name(SCORE).unwrap(), XML.len() - 1).is_err());
    }

    #[test]
    fn bcfs_uses_the_block_table_not_physical_sector_order() {
        let xml = format!("<GPIF>{}</GPIF>", "é".repeat(SECTOR / 2));
        let mut bcfs = pack_bcfs("score.gpif", xml.as_bytes());
        let disk = &mut bcfs[4..];
        disk[2 * SECTOR..].rotate_left(SECTOR);
        disk[SECTOR + 0x94..SECTOR + 0x9c].copy_from_slice(&[3, 0, 0, 0, 2, 0, 0, 0]);
        let contents = read(&bcfs, TabFormat::Gpx).unwrap();
        assert_eq!(contents.xml, xml);
        assert!(contents.backing_audio.is_none());
    }

    #[test]
    fn bcfz_literals_and_a_short_final_padding_byte() {
        let packed = compress_bcfz(&pack_bcfs("score.gpif", XML));
        assert_eq!(read(&packed, TabFormat::Gpx).unwrap().xml.as_bytes(), XML);
        // The final literal is incomplete, as in some real GP6 containers.
        let short = read(&packed[..packed.len() - 1], TabFormat::Gpx).unwrap();
        assert_eq!(short.xml.as_bytes(), XML);
        assert!(read(&packed[..packed.len() - 5], TabFormat::Gpx).is_err());
        // Same truncation, but now the missing byte belongs to the score.
        let full = compress_bcfz(&pack_bcfs("score.gpif", &[b'x'; SECTOR]));
        assert!(read(&full[..full.len() - 1], TabFormat::Gpx).is_err());
    }

    #[test]
    fn bcfz_overlapping_backref() {
        // Two literals 'a', 'b'; then width 3, distance 2, length 7.
        assert_eq!(
            unpack(&[9, 0, 0, 0, 0x2c, 0x2c, 0x53, 0x5c]).unwrap(),
            b"ababababa"
        );
        assert!(unpack(&[9, 0, 0, 0, 0x2c, 0x2c, 0x53]).is_err());
        assert!(unpack(&[9, 0, 0, 0, 0x80]).is_err()); // zero distance
        assert!(unpack(&[9, 0, 0, 0, 0x8e]).is_err()); // no preceding output
    }

    #[test]
    fn gpx_rejects_bad_sizes_pointers_and_short_headers() {
        for bad in [
            b"".as_slice(),
            b"BCFS",
            b"BCFZ\x04",
            b"BCFZ\xff\xff\xff\xff",
            b"xxxx",
        ] {
            assert!(read(bad, TabFormat::Gpx).is_err());
        }
        assert!(read(&pack_bcfs("other", XML), TabFormat::Gpx).is_err());
        let bcfs = pack_bcfs("score.gpif", XML);
        let entry = 4 + SECTOR;
        for (offset, value) in [(0x8c, u32::MAX), (0x94, u32::MAX), (0x94, 0)] {
            let mut bad = bcfs.clone();
            bad[entry + offset..entry + offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(read(&bad, TabFormat::Gpx).is_err());
        }
        for end in [entry + 8, entry + 0x95, 4 + 2 * SECTOR + XML.len() - 1] {
            assert!(read(&bcfs[..end], TabFormat::Gpx).is_err());
        }
    }
}
