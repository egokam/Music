//! San Francisco, taken from Apple the first time it is missing.
//!
//! Apple gives its font away as a 220 MB disk image and does not let others pass it
//! on. All of its weights are also in one variable font, the last file of the image,
//! so only the end of the image is asked for: about 14 MB.
//!
//! The image is a list of blocks, plain or LZFSE. Inside is a package whose files are
//! one long Deflate stream, which can be entered at the start of any of its blocks:
//! what refers to the text before it comes out wrong, but that is soon left behind.
//! The checksum of the font tells whether it is whole.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

use miniz_oxide::inflate::core::{decompress, inflate_flags, DecompressorOxide};

const IMAGE: &str = "https://devimages-cdn.apple.com/design/resources/download/SF-Pro.dmg";
/// Where the font is in the package, as `cpio` writes it.
const NAME: &[u8] = b"./Library/Fonts/SF-Pro.ttf\0";
/// How much of the end of the image is read, and how much if that is too little.
const TAILS: [u64; 2] = [14_500_000, 30_000_000];
/// The most the end of the image can unpack to.
const UNPACKED: usize = 96 << 20;
/// How far back a Deflate stream can refer.
const WINDOW: usize = 32 << 10;
const SECTOR: u64 = 512;

/// The font as Apple makes it, drawn for titles.
pub(crate) const DISPLAY: &str = "SF-Pro-Display.ttf";
/// The same font, drawn for small text.
pub(crate) const TEXT: &str = "SF-Pro-Text.ttf";

pub(crate) fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("fonts")
}

/// Puts the two fonts in `folder`.
pub(crate) async fn download(client: reqwest::Client, folder: PathBuf) -> Result<(), String> {
    let (end, total) = read(&client, "bytes=-512".into()).await?;
    let blocks = {
        let (offset, length) = table_place(&end).ok_or("not a disk image")?;
        if length > 1 << 20 || offset.checked_add(length).is_none_or(|end| end > total) {
            return Err("unexpected disk image".into());
        }
        let range = format!("bytes={offset}-{}", offset + length - 1);
        blocks(&read(&client, range).await?.0).ok_or("the disk image can't be read")?
    };
    for tail in TAILS {
        let (wanted, place) = last_blocks(&blocks, tail).ok_or("the disk image is empty")?;
        if place.end > total || place.end - place.start > 2 * tail {
            return Err("unexpected disk image".into());
        }
        let range = format!("bytes={}-{}", place.start, place.end - 1);
        let bytes = read(&client, range).await?.0;
        let folder = folder.clone();
        let found = tokio::task::spawn_blocking(move || {
            let Some(font) = unpack(&wanted, place.start, &bytes).and_then(|end| find(&end)) else {
                return Ok(false);
            };
            let text = for_small_text(font.clone()).ok_or("the font has no optical size")?;
            save(&folder, &font, &text).map_err(|error| error.to_string())?;
            Ok::<_, String>(true)
        })
        .await
        .map_err(|error| error.to_string())??;
        if found {
            return Ok(());
        }
    }
    Err("the font is not where it was".into())
}

/// Part of the image, and the length of the whole.
async fn read(client: &reqwest::Client, range: String) -> Result<(Vec<u8>, u64), String> {
    let answer = client
        .get(IMAGE)
        .header(reqwest::header::RANGE, range)
        .timeout(Duration::from_secs(600))
        .send()
        .await
        .map_err(|error| error.to_string())?;
    // Anything else would be the whole image.
    if answer.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        return Err(format!("unexpected answer {}", answer.status()));
    }
    let total = answer
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|range| range.to_str().ok()?.rsplit('/').next()?.parse().ok())
        .ok_or("the length of the disk image is missing")?;
    let bytes = answer.bytes().await.map_err(|error| error.to_string())?;
    Ok((bytes.to_vec(), total))
}

fn number<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at.checked_add(N)?)?.try_into().ok()
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    number(bytes, at).map(u16::from_be_bytes)
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    number(bytes, at).map(u32::from_be_bytes)
}

fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    number(bytes, at).map(u64::from_be_bytes)
}

/// Offset and length of the list of blocks, from the last 512 bytes of the image.
fn table_place(end: &[u8]) -> Option<(u64, u64)> {
    end.starts_with(b"koly")
        .then(|| Some((u64_at(end, 216)?, u64_at(end, 224)?)))?
        .filter(|place| place.1 > 0)
}

#[derive(Clone, Debug, PartialEq)]
struct Block {
    /// Where its content is in the disk.
    disk: Range<u64>,
    /// Where it is in the image.
    file: Range<u64>,
    lzfse: bool,
}

/// The blocks of the largest partition.
fn blocks(table: &[u8]) -> Option<Vec<Block>> {
    let table: plist::Value = plist::from_bytes(table).ok()?;
    let partitions = table
        .as_dictionary()?
        .get("resource-fork")?
        .as_dictionary()?
        .get("blkx")?
        .as_array()?;
    let largest = partitions
        .iter()
        .filter_map(|partition| partition.as_dictionary()?.get("Data")?.as_data())
        .max_by_key(|data| u64_at(data, 16))?;
    let first = u64_at(largest, 8)?;
    let base = u64_at(largest, 24)?;
    let mut found = Vec::new();
    for entry in largest.get(204..)?.chunks_exact(40) {
        let kind = u32_at(entry, 0)?;
        let lzfse = match kind {
            1 => false,
            0x8000_0007 => true,
            // Empty space, comments and the end of the list.
            0 | 2 | 0x7FFF_FFFE | 0xFFFF_FFFF => continue,
            _ => return None,
        };
        let start = first.checked_add(u64_at(entry, 8)?)?.checked_mul(SECTOR)?;
        let length = u64_at(entry, 16)?.checked_mul(SECTOR)?;
        let offset = base.checked_add(u64_at(entry, 24)?)?;
        found.push(Block {
            disk: start..start.checked_add(length)?,
            file: offset..offset.checked_add(u64_at(entry, 32)?)?,
            lzfse,
        });
    }
    found.sort_by_key(|block| block.disk.start);
    Some(found)
}

/// The blocks with the last `tail` bytes of the disk, and where they are in the image.
fn last_blocks(blocks: &[Block], tail: u64) -> Option<(Vec<Block>, Range<u64>)> {
    let from = blocks.last()?.disk.end.saturating_sub(tail);
    let mut wanted: Vec<Block> = blocks
        .iter()
        .filter(|block| block.disk.end > from)
        .cloned()
        .collect();
    let first = wanted.first_mut()?;
    // A plain block can be read from anywhere.
    if !first.lzfse && first.disk.start < from {
        first.file.start += from - first.disk.start;
        first.disk.start = from;
    }
    let start = wanted.iter().map(|block| block.file.start).min()?;
    let end = wanted.iter().map(|block| block.file.end).max()?;
    Some((wanted, start..end))
}

/// The content of the blocks. `bytes` begins at `offset` of the image.
fn unpack(blocks: &[Block], offset: u64, bytes: &[u8]) -> Option<Vec<u8>> {
    let start = blocks.first()?.disk.start;
    let length = usize::try_from(blocks.last()?.disk.end - start).ok()?;
    if length > UNPACKED {
        return None;
    }
    let mut disk = vec![0; length];
    for block in blocks {
        let from = usize::try_from(block.file.start - offset).ok()?;
        let to = usize::try_from(block.file.end - offset).ok()?;
        let packed = bytes.get(from..to)?;
        let mut unpacked = Vec::new();
        let content = if block.lzfse {
            lzfse_rust::decode_bytes(packed, &mut unpacked).ok()?;
            &unpacked[..]
        } else {
            packed
        };
        let at = usize::try_from(block.disk.start - start).ok()?;
        let room = usize::try_from(block.disk.end - block.disk.start).ok()?;
        let length = content.len().min(room);
        disk.get_mut(at..at + length)?
            .copy_from_slice(&content[..length]);
    }
    Some(disk)
}

/// Reads the Deflate stream in `data` from one of its bits into `out`, after a window
/// of zeros. Returns how much came out.
fn inflate(data: &[u8], bit: usize, out: &mut [u8]) -> usize {
    let shift = bit % 8;
    let data = &data[bit / 8..];
    let shifted: Vec<u8>;
    let input = if shift == 0 {
        data
    } else {
        let next = data.iter().skip(1).chain(&[0]);
        shifted = data
            .iter()
            .zip(next)
            .map(|(byte, next)| byte >> shift | next << (8 - shift))
            .collect();
        &shifted
    };
    let flags = inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF
        | inflate_flags::TINFL_FLAG_HAS_MORE_INPUT;
    decompress(&mut DecompressorOxide::new(), input, out, WINDOW, flags).2
}

/// The font in the end of a package that begins anywhere.
fn find(data: &[u8]) -> Option<Vec<u8>> {
    // What is read of each place to tell whether a block starts there: first a
    // little, as nearly all of them are wrong at once.
    const LOOKS: [(usize, usize); 2] = [(4 << 10, 2 << 10), (128 << 10, 128 << 10)];
    let mut sample = vec![0; WINDOW + LOOKS[1].1];
    let mut out = Vec::new();
    for bit in 0..data.len().min(4 << 20) * 8 {
        let head = u32::from_le_bytes(number(data, bit / 8)?) >> (bit % 8);
        // One with its own codes, not the last, and with counts that can be.
        if head & 7 != 4 || head >> 3 & 31 > 29 || head >> 8 & 31 > 29 {
            continue;
        }
        let starts = LOOKS.iter().all(|&(input, output)| {
            let input = &data[..(bit / 8 + input).min(data.len())];
            sample[..WINDOW].fill(0);
            inflate(input, bit, &mut sample[..WINDOW + output]) >= output
        });
        if !starts {
            continue;
        }
        out.resize(WINDOW + UNPACKED, 0);
        out[..WINDOW].fill(0);
        let length = inflate(data, bit, &mut out);
        if let Some(font) = font_in(&out[WINDOW..WINDOW + length]) {
            return Some(font.to_vec());
        }
    }
    None
}

/// The font among the files of a `cpio` archive, if it is whole.
fn font_in(files: &[u8]) -> Option<&[u8]> {
    const HEADER: usize = 76;
    let mut from = 0;
    while let Some(at) = files
        .get(from..)?
        .windows(NAME.len())
        .position(|w| w == NAME)
    {
        let name = from + at;
        from = name + NAME.len();
        let Some(header) = name.checked_sub(HEADER).map(|start| &files[start..name]) else {
            continue;
        };
        let length = std::str::from_utf8(&header[65..])
            .ok()
            .and_then(|digits| usize::from_str_radix(digits, 8).ok());
        let font = length.and_then(|length| files.get(from..from.checked_add(length)?));
        if let Some(font) = font.filter(|font| header.starts_with(b"070707") && is_whole(font)) {
            return Some(font);
        }
    }
    None
}

/// Every font is made to add up to the same number.
fn is_whole(font: &[u8]) -> bool {
    let sum = font.chunks(4).fold(0u32, |sum, chunk| {
        let mut word = [0; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum.wrapping_add(u32::from_be_bytes(word))
    });
    font.len() > 12 && sum == 0xB1B0_AFBA
}

/// Where a table of the font begins.
fn table(font: &[u8], tag: &[u8; 4]) -> Option<usize> {
    let count = usize::from(u16_at(font, 4)?);
    font.get(12..12 + count * 16)?
        .chunks_exact(16)
        .find(|entry| entry.starts_with(tag))
        .and_then(|entry| usize::try_from(u32_at(entry, 8)?).ok())
}

/// Makes the drawing for small text the one the font starts from. Whoever draws the
/// text chooses only the weight, and would always get the drawing for titles.
fn for_small_text(mut font: Vec<u8>) -> Option<Vec<u8>> {
    const SMALLEST: i16 = -(1 << 14);
    let fvar = table(&font, b"fvar")?;
    let axes = fvar + usize::from(u16_at(&font, fvar + 4)?);
    let count = usize::from(u16_at(&font, fvar + 8)?);
    let size = usize::from(u16_at(&font, fvar + 10)?);
    let optical = (0..count).find(|axis| number(&font, axes + axis * size) == Some(*b"opsz"))?;
    let axis = axes + optical * size;
    // Only the weight is ever asked for: the optical size answers to it too, over
    // the same range, and the table below makes every answer the smallest size.
    let mut record = b"wght".to_vec();
    for value in [1u32, 1000, 1000] {
        record.extend((value << 16).to_be_bytes());
    }
    font.get_mut(axis..axis + record.len())?
        .copy_from_slice(&record);
    // The table that bends each axis: pairs of a place and where it is moved to.
    let mut at = table(&font, b"avar")? + 8;
    for _ in 0..optical {
        at += 2 + usize::from(u16_at(&font, at)?) * 4;
    }
    for pair in 0..usize::from(u16_at(&font, at)?) {
        let place = at + 2 + pair * 4;
        if u16_at(&font, place)? as i16 <= 0 {
            font.get_mut(place + 2..place + 4)?
                .copy_from_slice(&SMALLEST.to_be_bytes());
        }
    }
    Some(font)
}

fn save(folder: &Path, display: &[u8], text: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    // Whole or not at all, even if the app closes meanwhile.
    for (name, font) in [(DISPLAY, display), (TEXT, text)] {
        let unfinished = folder.join(format!("{name}.part"));
        std::fs::write(&unfinished, font)?;
        std::fs::rename(unfinished, folder.join(name))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bytes that compress a little, as those of a font do.
    fn noise(length: usize, mut seed: u32) -> Vec<u8> {
        std::iter::repeat_with(|| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed % 61 * (seed >> 9) % 97) as u8
        })
        .take(length)
        .collect()
    }

    fn file(name: &[u8], content: &[u8]) -> Vec<u8> {
        let mut file = format!("070707{:053}{:06o}{:011o}", 0, name.len(), content.len());
        assert_eq!(file.len(), 76);
        file.push_str(std::str::from_utf8(name).expect("name"));
        [file.as_bytes(), content].concat()
    }

    #[test]
    fn the_font_comes_out_of_the_end_of_the_package() {
        let mut font = noise(400_000, 7);
        font[8..12].fill(0);
        let sum = font.chunks(4).fold(0u32, |sum, word| {
            sum.wrapping_add(u32::from_be_bytes(word.try_into().expect("word")))
        });
        font[8..12].copy_from_slice(&0xB1B0_AFBA_u32.wrapping_sub(sum).to_be_bytes());
        assert!(is_whole(&font));
        let files = [
            file(
                b"./Library/Fonts/SF-Pro-Text-Thin.otf\0",
                &noise(3_000_000, 3),
            ),
            file(NAME, &font),
            file(b"TRAILER!!!\0", &[]),
        ]
        .concat();
        let package = miniz_oxide::deflate::compress_to_vec(&files, 6);
        let cut = package.len() - 1_200_000;
        assert_eq!(find(&package[cut..]).as_deref(), Some(&font[..]));
        // Begun after the font, or spoilt, there is nothing to give.
        assert_eq!(find(&package[package.len() - 200_000..]), None);
        font[1000] ^= 1;
        assert!(!is_whole(&font));
    }

    #[test]
    fn only_the_end_of_the_disk_is_asked_for() {
        let block = |disk: Range<u64>, file: Range<u64>, lzfse| Block { disk, file, lzfse };
        let all = [
            block(0..100, 0..40, true),
            block(100..500, 40..440, false),
            block(500..600, 440..470, true),
        ];
        let (wanted, place) = last_blocks(&all, 150).expect("blocks");
        assert_eq!(place, 390..470);
        assert_eq!(wanted, [block(450..500, 390..440, false), all[2].clone()]);
        // A compressed block is read whole.
        assert_eq!(last_blocks(&all, 50).expect("blocks").1, 440..470);
    }

    #[tokio::test]
    #[ignore = "downloads 14 MB from Apple"]
    async fn apple_still_has_the_font_there() {
        let folder = std::env::temp_dir().join(format!("am-fonts-{}", std::process::id()));
        let began = std::time::Instant::now();
        download(reqwest::Client::new(), folder.clone())
            .await
            .expect("fonts");
        println!("{:?}", began.elapsed());
        let mut text = rust_glass::text::TextEngine::new();
        crate::fonts::Fonts::default().load(&mut text, &folder);
        assert!(text.has_family("SF Pro Text") && text.has_family("SF Pro Display"));
        let mut width = |family: &'static str, weight| {
            let style = rust_glass::text::TextStyle::new(15.0).weight(weight);
            text.layout("Recently Played", &style.family(family)).size.x
        };
        use rust_glass::text::Weight::{Bold, Regular};
        // Small text is drawn wider, and every weight is there.
        let regular = width("SF Pro Text", Regular);
        println!("{regular} {}", width("SF Pro Display", Regular));
        assert!(regular > width("SF Pro Display", Regular) + 1.0);
        assert!(width("SF Pro Text", Bold) > regular + 1.0);
        assert!(is_whole(
            &std::fs::read(folder.join(DISPLAY)).expect("font")
        ));
        std::fs::remove_dir_all(folder).expect("clean up");
    }
}
