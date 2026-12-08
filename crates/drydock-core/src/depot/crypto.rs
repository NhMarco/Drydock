//! Cryptography and decompression primitives for Steam depot chunks.
//!
//! A depot chunk downloaded from the Steam CDN is **encrypted** with the depot's 32-byte AES key
//! and then **compressed** (either Valve's "VZip"/LZMA container or a plain deflate/zip stream).
//! Recovering the raw bytes is: [`symmetric_decrypt`] → [`decompress`], after which the chunk's
//! Adler-32 ([`adler32`]) must match the manifest. This mirrors SteamKit2's `CryptoHelper`,
//! `VZipUtil` and `DepotChunk.Process`.

use std::io::Read;

use aes::Aes256;
use aes::cipher::block_padding::Pkcs7;
use aes::cipher::generic_array::GenericArray;
use aes::cipher::{BlockDecrypt, BlockDecryptMut, KeyInit, KeyIvInit};
use thiserror::Error;

type Aes256CbcDec = cbc::Decryptor<Aes256>;

const VZIP_HEADER: u16 = 0x5A56; // "VZ"
const VZIP_FOOTER: u16 = 0x767A; // "zv"
/// VSZ (zstd) container framing: 8-byte header ("VSZ" + version + u32 crc) and a 15-byte footer
/// (u32 crc + u64 uncompressed size + "zsv").
const VSZ_HEADER_LEN: usize = 8;
const VSZ_FOOTER_LEN: usize = 15;
/// Steam cuts depot files into chunks of at most 1 MiB; a container claiming far more is broken.
pub(crate) const MAXIMUM_CHUNK_BYTES: u32 = 16 * 1024 * 1024;

pub(crate) fn read_bounded<R: Read>(reader: R, max_bytes: usize, hint: u64) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(crate::safe_path::capacity_hint(hint).min(max_bytes));
    let cap = (max_bytes as u64).saturating_add(1);
    reader
        .take(cap)
        .read_to_end(&mut out)
        .map_err(|error| error.to_string())?;
    if out.len() > max_bytes {
        return Err(format!("payload exceeds maximum size of {max_bytes} bytes"));
    }
    Ok(out)
}

#[derive(Debug, Error)]
pub enum ChunkError {
    #[error("encrypted chunk is too short")]
    TooShort,
    #[error("AES decryption failed: {0}")]
    Decrypt(&'static str),
    #[error("VZip container is malformed: {0}")]
    Vzip(&'static str),
    #[error("VSZ container is malformed: {0}")]
    Vsz(&'static str),
    #[error("LZMA decode failed: {0}")]
    Lzma(String),
    #[error("zstd decode failed: {0}")]
    Zstd(String),
    #[error("deflate/zip decode failed: {0}")]
    Inflate(String),
    #[error("chunk checksum mismatch (expected {expected:08x}, got {actual:08x})")]
    Checksum { expected: u32, actual: u32 },
}

/// Steam's symmetric decrypt (`CryptoHelper.SymmetricDecrypt`): the first 16 bytes are the IV
/// encrypted with AES-256-**ECB**; decrypting that block with the key yields the real IV, which
/// then decrypts the remainder with AES-256-**CBC** (PKCS7-padded).
pub fn symmetric_decrypt(input: &[u8], key: &[u8; 32]) -> Result<Vec<u8>, ChunkError> {
    if input.len() < 32 || !input.len().is_multiple_of(16) {
        return Err(ChunkError::TooShort);
    }
    // Recover the IV: ECB-decrypt the first block (no chaining, no padding).
    let cipher = Aes256::new(GenericArray::from_slice(key));
    let mut iv = GenericArray::clone_from_slice(&input[..16]);
    cipher.decrypt_block(&mut iv);

    let decryptor = Aes256CbcDec::new(GenericArray::from_slice(key), &iv);
    decryptor
        .decrypt_padded_vec_mut::<Pkcs7>(&input[16..])
        .map_err(|_| ChunkError::Decrypt("CBC/PKCS7 unpad"))
}

/// Decompresses a decrypted chunk by its container magic: `VSZ` (zstd, modern games), `VZ` (VZip /
/// LZMA), a `PK` ZIP archive, or a bare deflate/zlib stream. Returns the raw file bytes.
pub fn decompress(data: &[u8]) -> Result<Vec<u8>, ChunkError> {
    if data.len() >= 3 && data[0] == b'V' && data[1] == b'S' && data[2] == b'Z' {
        return vsz_decompress(data);
    }
    if data.len() >= 2 && data[0] == b'V' && data[1] == b'Z' {
        return vzip_decompress(data);
    }
    if data.len() >= 4 && &data[..4] == b"PK\x03\x04" {
        return zip_single_entry(data);
    }
    // Fall back to a raw zlib/deflate stream.
    inflate(data)
}

/// Decodes a Valve "VSZ" container: `VSZ` + version + u32, a **zstd** frame, and a 15-byte footer.
fn vsz_decompress(data: &[u8]) -> Result<Vec<u8>, ChunkError> {
    if data.len() < VSZ_HEADER_LEN + VSZ_FOOTER_LEN {
        return Err(ChunkError::Vsz("too short"));
    }
    let footer = &data[data.len() - VSZ_FOOTER_LEN..];
    if &footer[12..15] != b"zsv" {
        return Err(ChunkError::Vsz("bad footer"));
    }
    let declared_size = u64::from_le_bytes(footer[4..12].try_into().unwrap_or([0; 8]));
    if declared_size > u64::from(MAXIMUM_CHUNK_BYTES) {
        return Err(ChunkError::Vsz("declared size too large"));
    }
    // The zstd frame sits between the fixed header and footer; it is exactly one self-contained
    // frame, so a plain streaming decode reads it to completion.
    let frame = &data[VSZ_HEADER_LEN..data.len() - VSZ_FOOTER_LEN];
    let decoder = zstd::stream::read::Decoder::new(frame).map_err(|e| ChunkError::Zstd(e.to_string()))?;
    read_bounded(decoder, MAXIMUM_CHUNK_BYTES as usize, declared_size).map_err(ChunkError::Zstd)
}

/// Decodes a Valve "VZip" container: `VZ` + version `a` + u32 timestamp, then 5 LZMA property
/// bytes, the LZMA stream, and a 10-byte footer (`crc:u32`, `size:u32`, `zv`).
fn vzip_decompress(data: &[u8]) -> Result<Vec<u8>, ChunkError> {
    // 7-byte header + 5 property bytes + 10-byte footer are the fixed overhead.
    if data.len() < 22 {
        return Err(ChunkError::Vzip("too short"));
    }
    if u16::from_le_bytes([data[0], data[1]]) != VZIP_HEADER || data[2] != b'a' {
        return Err(ChunkError::Vzip("bad header"));
    }
    let footer = &data[data.len() - 10..];
    if u16::from_le_bytes([footer[8], footer[9]]) != VZIP_FOOTER {
        return Err(ChunkError::Vzip("bad footer"));
    }
    let output_size = u32::from_le_bytes([footer[4], footer[5], footer[6], footer[7]]);
    // The decoder sizes its dictionary from the declared output, so an absurd size is refused
    // before anything is allocated.
    if output_size > MAXIMUM_CHUNK_BYTES {
        return Err(ChunkError::Vzip("declared size too large"));
    }
    let properties = data[7];
    let dictionary_size = u32::from_le_bytes([data[8], data[9], data[10], data[11]]);
    let stream = &data[12..data.len() - 10];

    // Depot chunks are mostly already-compressed game data, which makes LZMA decoding the slowest
    // step of a download by far; `lzma-rust2` decodes it about twice as fast as `lzma-rs` did.
    let reader = lzma_rust2::LzmaReader::new_with_props(
        stream,
        u64::from(output_size),
        properties,
        dictionary_size,
        None,
    )
    .map_err(|e| ChunkError::Lzma(e.to_string()))?;
    read_bounded(reader, MAXIMUM_CHUNK_BYTES as usize, u64::from(output_size)).map_err(ChunkError::Lzma)
}

/// Unzips the single stored/deflated entry of a chunk that Steam delivered as a ZIP archive.
fn zip_single_entry(data: &[u8]) -> Result<Vec<u8>, ChunkError> {
    let reader = std::io::Cursor::new(data);
    let mut archive = zip::ZipArchive::new(reader).map_err(|e| ChunkError::Inflate(e.to_string()))?;
    if archive.is_empty() {
        return Err(ChunkError::Inflate("empty zip".into()));
    }
    let file = archive
        .by_index(0)
        .map_err(|e| ChunkError::Inflate(e.to_string()))?;
    if file.size() > u64::from(MAXIMUM_CHUNK_BYTES) {
        return Err(ChunkError::Inflate(format!(
            "declared zip entry size {} exceeds maximum {}",
            file.size(),
            MAXIMUM_CHUNK_BYTES
        )));
    }
    let hint = file.size();
    read_bounded(file, MAXIMUM_CHUNK_BYTES as usize, hint).map_err(ChunkError::Inflate)
}

/// Inflates a raw zlib/deflate stream.
fn inflate(data: &[u8]) -> Result<Vec<u8>, ChunkError> {
    if let Ok(out) = read_bounded(
        flate2::read::ZlibDecoder::new(data),
        MAXIMUM_CHUNK_BYTES as usize,
        0,
    ) {
        return Ok(out);
    }
    // Some streams are raw deflate without the zlib wrapper.
    read_bounded(
        flate2::read::DeflateDecoder::new(data),
        MAXIMUM_CHUNK_BYTES as usize,
        0,
    )
    .map_err(ChunkError::Inflate)
}

/// The chunk checksum Steam stores in the manifest (`ChunkData.crc`). This is SteamKit2's
/// `Utils.AdlerHash`, which is an Adler-32 **variant that starts `a = 0, b = 0`** (not the standard
/// `a = 1`), returning `a | (b << 16)`.
///
/// Every downloaded chunk and every chunk a verify reads goes through this, so it uses the SIMD
/// implementation; starting it from the checksum 0 gives exactly this variant.
#[must_use]
pub fn steam_adler_hash(data: &[u8]) -> u32 {
    let mut hash = simd_adler32::Adler32::from_checksum(0);
    hash.write(data);
    hash.finish()
}

/// The plain loop [`steam_adler_hash`] must agree with.
#[cfg(test)]
fn scalar_steam_adler_hash(data: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let mut a: u32 = 0;
    let mut b: u32 = 0;
    // Reduce every 5552 bytes so the running sums never overflow u32.
    for block in data.chunks(5552) {
        for &byte in block {
            a += u32::from(byte);
            b += a;
        }
        a %= MOD;
        b %= MOD;
    }
    a | (b << 16)
}

/// The inverse of [`symmetric_decrypt`], used only to build round-trip test vectors (also consumed
/// by the manifest module's filename-decryption test).
#[cfg(test)]
pub(crate) fn symmetric_encrypt(plaintext: &[u8], key: &[u8; 32], iv: &[u8; 16]) -> Vec<u8> {
    use aes::cipher::block_padding::Pkcs7;
    use aes::cipher::{BlockEncrypt, BlockEncryptMut};
    type Aes256CbcEnc = cbc::Encryptor<Aes256>;

    let cipher = Aes256::new(GenericArray::from_slice(key));
    let mut iv_block = GenericArray::clone_from_slice(iv);
    cipher.encrypt_block(&mut iv_block); // ECB-encrypt the IV to form the header block
    let body = Aes256CbcEnc::new(GenericArray::from_slice(key), iv.into())
        .encrypt_padded_vec_mut::<Pkcs7>(plaintext);
    let mut out = iv_block.to_vec();
    out.extend_from_slice(&body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_adler_known_answer() {
        // SteamKit's a=0-seeded variant: empty -> 0, "A" -> 65 | (65<<16).
        assert_eq!(steam_adler_hash(b""), 0);
        assert_eq!(steam_adler_hash(b"A"), 65 | (65 << 16));
        // "AB": a = 65+66 = 131, b = 65 + 131 = 196.
        assert_eq!(steam_adler_hash(b"AB"), 131 | (196 << 16));
    }

    #[test]
    fn the_fast_checksum_matches_the_plain_loop() {
        // Lengths around the SIMD block sizes and the 5552-byte reduction interval, and bytes that
        // push the sums towards their modulus.
        for length in [
            0,
            1,
            15,
            16,
            17,
            31,
            32,
            33,
            63,
            64,
            65,
            5551,
            5552,
            5553,
            70_000,
            1 << 20,
        ] {
            let high = vec![0xFF_u8; length];
            let mixed: Vec<u8> = (0..length).map(|index| (index * 131 % 251) as u8).collect();
            assert_eq!(
                steam_adler_hash(&high),
                scalar_steam_adler_hash(&high),
                "0xFF x {length}"
            );
            assert_eq!(
                steam_adler_hash(&mixed),
                scalar_steam_adler_hash(&mixed),
                "mixed x {length}"
            );
        }
    }

    #[test]
    fn symmetric_decrypt_round_trips() {
        let key = [7u8; 32];
        let iv = [3u8; 16];
        let plaintext = b"The quick brown fox jumps over 13 depots.".to_vec();
        let encrypted = symmetric_encrypt(&plaintext, &key, &iv);
        let decrypted = symmetric_decrypt(&encrypted, &key).expect("decrypt");
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn symmetric_decrypt_rejects_short_input() {
        assert!(matches!(
            symmetric_decrypt(&[0u8; 16], &[0u8; 32]),
            Err(ChunkError::TooShort)
        ));
    }

    #[test]
    fn decompress_handles_vsz_zstd() {
        let raw = b"modern depots use zstd for chunks; ".repeat(40);
        let frame = zstd::stream::encode_all(&raw[..], 3).unwrap();
        let mut container = Vec::new();
        container.extend_from_slice(b"VSZa"); // magic + version
        container.extend_from_slice(&0u32.to_le_bytes()); // header crc
        container.extend_from_slice(&frame);
        container.extend_from_slice(&0u32.to_le_bytes()); // footer crc
        container.extend_from_slice(&(raw.len() as u64).to_le_bytes()); // uncompressed size
        container.extend_from_slice(b"zsv"); // footer magic
        assert_eq!(decompress(&container).unwrap(), raw);
    }

    /// Packs `raw` the way Steam ships most depot chunks: a VZip container around a raw LZMA stream.
    fn vzip(raw: &[u8], declared_size: u32) -> Vec<u8> {
        use std::io::Write;
        let options = lzma_rust2::LzmaOptions::with_preset(6);
        let mut writer =
            lzma_rust2::LzmaWriter::new(Vec::new(), &options, false, false, Some(raw.len() as u64)).unwrap();
        writer.write_all(raw).unwrap();
        let properties = writer.props();
        let stream = writer.finish().unwrap();
        let mut container = b"VZa".to_vec();
        container.extend_from_slice(&0u32.to_le_bytes()); // timestamp
        container.push(properties);
        container.extend_from_slice(&options.dict_size.to_le_bytes());
        container.extend_from_slice(&stream);
        container.extend_from_slice(&0u32.to_le_bytes()); // crc
        container.extend_from_slice(&declared_size.to_le_bytes());
        container.extend_from_slice(b"zv");
        container
    }

    #[test]
    fn decompress_handles_vzip_lzma() {
        let raw: Vec<u8> = b"most depot chunks are VZip; "
            .iter()
            .copied()
            .cycle()
            .take(300_000)
            .enumerate()
            .map(|(index, byte)| if index % 97 == 0 { index as u8 } else { byte })
            .collect();
        assert_eq!(decompress(&vzip(&raw, raw.len() as u32)).unwrap(), raw);
    }

    #[test]
    fn a_vzip_claiming_a_huge_size_is_refused_before_decoding() {
        let raw = b"tiny".to_vec();
        assert!(matches!(
            decompress(&vzip(&raw, u32::MAX)),
            Err(ChunkError::Vzip(_))
        ));
        // A size that does not match the stream is an error, not a short or padded chunk.
        assert!(!matches!(decompress(&vzip(&raw, 64)), Ok(out) if out.len() == 64));
    }

    #[test]
    fn decompress_handles_deflate() {
        use flate2::Compression;
        use flate2::write::ZlibEncoder;
        use std::io::Write;
        let raw = b"depot chunk payload that compresses".repeat(4);
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&raw).unwrap();
        let compressed = encoder.finish().unwrap();
        assert_eq!(decompress(&compressed).unwrap(), raw);
    }

    #[test]
    fn oversize_bombs_are_rejected_across_formats() {
        use flate2::Compression;
        use flate2::write::ZlibEncoder;
        use std::io::Write;

        let zeros = vec![0u8; (MAXIMUM_CHUNK_BYTES as usize) + 64 * 1024];

        // 1. Zlib bomb exceeding MAXIMUM_CHUNK_BYTES
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::best());
        zlib.write_all(&zeros).unwrap();
        let zlib_bytes = zlib.finish().unwrap();
        assert!(matches!(decompress(&zlib_bytes), Err(ChunkError::Inflate(_))));

        // 2. Zip entry exceeding MAXIMUM_CHUNK_BYTES
        let mut zip_buf = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut zip_buf);
            writer
                .start_file("chunk", zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(&zeros).unwrap();
            writer.finish().unwrap();
        }
        assert!(matches!(
            decompress(zip_buf.get_ref()),
            Err(ChunkError::Inflate(_))
        ));

        // 3. VSZ zstd bomb claiming small size in footer while decompressing > limit
        let frame = zstd::bulk::compress(&zeros, 1).unwrap();
        let mut vsz = b"VSZa".to_vec();
        vsz.extend_from_slice(&0u32.to_le_bytes());
        vsz.extend_from_slice(&frame);
        vsz.extend_from_slice(&0u32.to_le_bytes());
        vsz.extend_from_slice(&128u64.to_le_bytes());
        vsz.extend_from_slice(b"zsv");
        assert!(matches!(decompress(&vsz), Err(ChunkError::Zstd(_))));

        // 4. VSZ claiming > MAXIMUM_CHUNK_BYTES in footer fails immediately
        let mut vsz_declared = b"VSZa".to_vec();
        vsz_declared.extend_from_slice(&0u32.to_le_bytes());
        vsz_declared.extend_from_slice(&zstd::bulk::compress(b"hi", 1).unwrap());
        vsz_declared.extend_from_slice(&0u32.to_le_bytes());
        vsz_declared.extend_from_slice(&(u64::from(MAXIMUM_CHUNK_BYTES) + 1).to_le_bytes());
        vsz_declared.extend_from_slice(b"zsv");
        assert!(matches!(decompress(&vsz_declared), Err(ChunkError::Vsz(_))));
    }
}
