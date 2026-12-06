//! Bounded block compression for a streamed checkpoint. Each block length
//! includes only its payload; the container checksums headers and payloads.

use std::io::{self, Read, Write};

const BLOCK_SIZE: usize = 64 * 1024;

pub(super) struct Encoder<W> {
    pub(super) inner: W,
    compressed: Vec<u8>,
}

impl<W> Encoder<W> {
    pub(super) fn new(inner: W) -> Self {
        Self {
            inner,
            compressed: vec![0; lz4_flex::block::get_maximum_output_size(BLOCK_SIZE)],
        }
    }
}

impl<W: Write> Write for Encoder<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        for block in data.chunks(BLOCK_SIZE) {
            let compressed = lz4_flex::block::compress_into(block, &mut self.compressed)
                .map_err(io::Error::other)?;
            let payload = if compressed < block.len() {
                &self.compressed[..compressed]
            } else {
                block
            };
            // Both values are at most BLOCK_SIZE. Equal lengths denote raw
            // bytes, so there is no flag to get out of sync with the lengths.
            let mut header = [0; 8];
            let stored = u32::try_from(payload.len()).map_err(io::Error::other)?;
            let plain = u32::try_from(block.len()).map_err(io::Error::other)?;
            header[..4].copy_from_slice(&stored.to_le_bytes());
            header[4..].copy_from_slice(&plain.to_le_bytes());
            self.inner.write_all(&header)?;
            self.inner.write_all(payload)?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

pub(super) struct Decoder<R> {
    pub(super) inner: R,
    payload: Vec<u8>,
    decoded: Vec<u8>,
    offset: usize,
}

impl<R> Decoder<R> {
    pub(super) const fn new(inner: R) -> Self {
        Self {
            inner,
            payload: Vec::new(),
            decoded: Vec::new(),
            offset: 0,
        }
    }
}

impl<R: Read> Decoder<R> {
    fn read_block(&mut self) -> io::Result<bool> {
        let mut stored = [0; 4];
        if self.inner.read(&mut stored[..1])? == 0 {
            return Ok(false);
        }
        self.inner.read_exact(&mut stored[1..])?;
        let mut plain = [0; 4];
        self.inner.read_exact(&mut plain)?;
        let stored = u32::from_le_bytes(stored) as usize;
        let plain = u32::from_le_bytes(plain) as usize;
        if stored == 0 || stored > plain || plain > BLOCK_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid checkpoint block length",
            ));
        }
        self.decoded.resize(plain, 0);
        self.offset = 0;
        if stored == plain {
            self.inner.read_exact(&mut self.decoded)?;
        } else {
            self.payload.resize(stored, 0);
            self.inner.read_exact(&mut self.payload)?;
            let decoded = lz4_flex::block::decompress_into(&self.payload, &mut self.decoded)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            if decoded != plain {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "decoded checkpoint block length differs",
                ));
            }
        }
        Ok(true)
    }

    #[inline(never)]
    fn read_chunk(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || (self.offset == self.decoded.len() && !self.read_block()?) {
            return Ok(0);
        }
        let count = out.len().min(self.decoded.len() - self.offset);
        out[..count].copy_from_slice(&self.decoded[self.offset..self.offset + count]);
        self.offset += count;
        Ok(count)
    }
}

impl<R: Read> Read for Decoder<R> {
    #[inline]
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        // Streaming JSON asks for one byte at a time. Read directly from
        // the current decompressed block until the next block is needed.
        if let [byte] = out {
            if let Some(&value) = self.decoded.get(self.offset) {
                *byte = value;
                self.offset += 1;
                return Ok(1);
            }
        }
        self.read_chunk(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_blocks_round_trip_and_reject_truncation_or_invalid_lengths() {
        let mut input = vec![b'x'; BLOCK_SIZE * 2];
        input.push(b'z'); // Too small to benefit from compression.
        let mut encoder = Encoder::new(Vec::new());
        encoder.write_all(&input).unwrap();
        let stored_bytes = encoder.inner;
        assert!(stored_bytes.len() < BLOCK_SIZE);
        let mut output = Vec::new();
        Decoder::new(stored_bytes.as_slice())
            .read_to_end(&mut output)
            .unwrap();
        assert_eq!(output, input);
        let truncated = &stored_bytes[..stored_bytes.len() - 1];
        assert_eq!(
            Decoder::new(truncated)
                .read_to_end(&mut Vec::new())
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
        let invalid = [1, 0, 0, 0, 1, 0, 1, 0];
        assert_eq!(
            Decoder::new(&invalid[..])
                .read_to_end(&mut Vec::new())
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn checkpoint_decoding_mix_of_single_byte_and_bulk_reads_keeps_block_boundaries() {
        let mut encoded = Encoder::new(Vec::new());
        encoded.write_all(&vec![b'a'; BLOCK_SIZE]).unwrap();
        let mut bytes = encoded.inner;
        let raw = b"raw!";
        bytes.extend_from_slice(&4_u32.to_le_bytes());
        bytes.extend_from_slice(&4_u32.to_le_bytes());
        bytes.extend_from_slice(raw);
        let mut encoded = Encoder::new(bytes);
        encoded.write_all(&vec![b'b'; BLOCK_SIZE]).unwrap();

        let mut input = Decoder::new(encoded.inner.as_slice());
        let mut bulk = vec![0; BLOCK_SIZE + 1];
        assert_eq!(input.read(&mut []).unwrap(), 0);
        assert_eq!(input.read(&mut bulk).unwrap(), BLOCK_SIZE);
        assert!(bulk[..BLOCK_SIZE].iter().all(|&byte| byte == b'a'));
        let mut one = [0];
        for &expected in raw {
            assert_eq!(input.read(&mut one).unwrap(), 1);
            assert_eq!(one, [expected]);
        }
        for _ in 0..BLOCK_SIZE - 1 {
            assert_eq!(input.read(&mut one).unwrap(), 1);
            assert_eq!(one, [b'b']);
        }
        assert_eq!(input.read(&mut bulk).unwrap(), 1);
        assert_eq!(bulk[0], b'b');
        assert_eq!(input.read(&mut one).unwrap(), 0);
        assert_eq!(input.read(&mut bulk).unwrap(), 0);
    }
}
