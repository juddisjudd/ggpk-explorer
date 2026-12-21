use crate::ooz::sys::Ooz_Decompress;
use byteorder::{ByteOrder, LittleEndian};
use std::io::{self, Read, Seek, SeekFrom};
use std::ptr;

#[derive(Clone)]
pub struct Bundle {
    pub uncompressed_size: u32,
    pub total_payload_size: u32,
    pub head_payload_size: u32,
    pub first_file_encode: u32,
    pub uncompressed_size2: u64,
    pub total_payload_size2: u64,
    pub block_count: u32,
    pub chunk_size: u32,
    pub block_sizes: Vec<u32>,
    pub data_offset: u64,
}

impl Bundle {
    pub fn read_header<R: Read + Seek>(mut reader: R) -> io::Result<Self> {
        let mut header = [0u8; 60];
        reader.read_exact(&mut header)?;

        let uncompressed_size = LittleEndian::read_u32(&header[0..4]);
        let total_payload_size = LittleEndian::read_u32(&header[4..8]);
        let head_payload_size = LittleEndian::read_u32(&header[8..12]);
        let first_file_encode = LittleEndian::read_u32(&header[12..16]);
        // unk10 at 16..20
        let uncompressed_size2 = LittleEndian::read_u64(&header[20..28]);
        let total_payload_size2 = LittleEndian::read_u64(&header[28..36]);
        let block_count = LittleEndian::read_u32(&header[36..40]);
        let chunk_size = LittleEndian::read_u32(&header[40..44]);
        // unk28 at 44..60

        let block_bytes = (block_count as usize)
            .checked_mul(4)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Block count overflow"))?;
        let mut block_sizes = Vec::with_capacity(block_count as usize);
        let mut block_sizes_buf = vec![0u8; block_bytes];
        reader.read_exact(&mut block_sizes_buf)?;

        for i in 0..block_count {
            let size =
                LittleEndian::read_u32(&block_sizes_buf[(i as usize) * 4..((i as usize) + 1) * 4]);
            block_sizes.push(size);
        }

        let data_offset = reader.stream_position()?;

        Ok(Self {
            uncompressed_size,
            total_payload_size,
            head_payload_size,
            first_file_encode,
            uncompressed_size2,
            total_payload_size2,
            block_count,
            chunk_size,
            block_sizes,
            data_offset,
        })
    }

    pub fn decompress<R: Read + Seek>(&self, mut reader: R) -> io::Result<Vec<u8>> {
        // ooz decoders may write up to 64 bytes past the destination end
        // ("The buffer supplied must have an additional 64 bytes of scratch
        // space at the end" — ooz/bun.h). Without this slack the final chunk
        // corrupts the heap, crashing the app with no trace during bulk
        // exports.
        const SAFE_SPACE: usize = 64;
        let size = self.uncompressed_size as usize;
        let mut output = vec![0u8; size + SAFE_SPACE];
        let output_ptr = output.as_mut_ptr();
        let mut output_offset = 0;

        reader.seek(SeekFrom::Start(self.data_offset))?;

        for &block_size in &self.block_sizes {
            let mut compressed_data = vec![0u8; block_size as usize];
            reader.read_exact(&mut compressed_data)?;

            let src_len = i32::try_from(block_size)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Compressed block too large"))?;
            let remaining = self.uncompressed_size as usize - output_offset;
            let dst_len = std::cmp::min(remaining, self.chunk_size as usize);

            let ret = unsafe {
                Ooz_Decompress(
                    compressed_data.as_ptr(),
                    src_len,
                    output_ptr.add(output_offset),
                    dst_len,
                    0,
                    0,
                    0,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    0,
                )
            };

            if ret != dst_len as i32 {
                println!("Ooz_Decompress FAILED: ret={}, dst_len={}", ret, dst_len);
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Ooz_Decompress failed: returned {}, expected {}",
                        ret, dst_len
                    ),
                ));
            } else {
                // println!("Ooz_Decompress success: {}", ret);
            }

            output_offset += dst_len;
        }

        output.truncate(size);
        Ok(output)
    }

    /// The `len` bytes from `start` of the decompressed bundle, decompressing only the chunks that hold them.
    pub fn decompress_range_from_slice(&self, data: &[u8], start: usize, len: usize) -> io::Result<Vec<u8>> {
        const SAFE_SPACE: usize = 64;
        let bad = |why: &str| io::Error::new(io::ErrorKind::InvalidData, why.to_string());
        let (size, chunk) = (self.uncompressed_size as usize, self.chunk_size as usize);
        let end = start.checked_add(len).filter(|end| *end <= size).ok_or_else(|| bad("Range past the bundle's end"))?;
        if len == 0 {
            return Ok(Vec::new());
        }
        if chunk == 0 {
            return Err(bad("Bundle has no chunk size"));
        }
        let (first, last) = (start / chunk, (end - 1) / chunk);
        let sizes = self.block_sizes.get(first..=last).ok_or_else(|| bad("Range past the bundle's blocks"))?;
        let mut input = self.data_offset as usize + self.block_sizes[..first].iter().map(|s| *s as usize).sum::<usize>();
        let mut output = vec![0u8; (last - first + 1) * chunk + SAFE_SPACE];
        let mut written = 0;
        for (i, &block) in sizes.iter().enumerate() {
            let block = block as usize;
            let compressed = data.get(input..input + block).ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "Compressed block out of bounds"))?;
            let dst_len = std::cmp::min(size - (first + i) * chunk, chunk);
            let src_len = i32::try_from(block).map_err(|_| bad("Compressed block too large"))?;
            let ret = unsafe { Ooz_Decompress(compressed.as_ptr(), src_len, output.as_mut_ptr().add(written), dst_len, 0, 0, 0, ptr::null_mut(), 0, ptr::null_mut(), ptr::null_mut(), ptr::null_mut(), 0, 0) };
            if ret != dst_len as i32 {
                return Err(bad(&format!("Ooz_Decompress failed: returned {ret}, expected {dst_len}")));
            }
            input += block;
            written += dst_len;
        }
        let from = start - first * chunk;
        output.truncate(from + len);
        output.drain(..from);
        Ok(output)
    }

    /// Decompresses a single `chunk_index` block from the bundle slice.
    pub fn decompress_chunk_from_slice(&self, data: &[u8], chunk_index: usize) -> io::Result<Vec<u8>> {
        const SAFE_SPACE: usize = 64;
        let bad = |why: &str| io::Error::new(io::ErrorKind::InvalidData, why.to_string());
        let (size, chunk) = (self.uncompressed_size as usize, self.chunk_size as usize);
        if chunk == 0 {
            return Err(bad("Bundle has no chunk size"));
        }
        let &block = self.block_sizes.get(chunk_index).ok_or_else(|| bad("Chunk index out of range"))?;
        let block = block as usize;
        let input = self.data_offset as usize + self.block_sizes[..chunk_index].iter().map(|s| *s as usize).sum::<usize>();
        let compressed = data.get(input..input + block).ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "Compressed block out of bounds"))?;
        let dst_len = std::cmp::min(size.saturating_sub(chunk_index * chunk), chunk);
        let src_len = i32::try_from(block).map_err(|_| bad("Compressed block too large"))?;
        let mut output = vec![0u8; dst_len + SAFE_SPACE];
        let ret = unsafe { Ooz_Decompress(compressed.as_ptr(), src_len, output.as_mut_ptr(), dst_len, 0, 0, 0, ptr::null_mut(), 0, ptr::null_mut(), ptr::null_mut(), ptr::null_mut(), 0, 0) };
        if ret != dst_len as i32 {
            return Err(bad(&format!("Ooz_Decompress failed: returned {ret}, expected {dst_len}")));
        }
        output.truncate(dst_len);
        Ok(output)
    }

    pub fn decompress_from_slice(&self, data: &[u8]) -> io::Result<Vec<u8>> {
        const SAFE_SPACE: usize = 64;
        let size = self.uncompressed_size as usize;
        let mut output = vec![0u8; size + SAFE_SPACE];
        let output_ptr = output.as_mut_ptr();
        let mut output_offset = 0;
        let mut input_offset = self.data_offset as usize;

        for &block_size in &self.block_sizes {
            let block_size = block_size as usize;
            let input_end = input_offset.checked_add(block_size).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "Block offset overflow")
            })?;
            if input_end > data.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Compressed block out of bounds",
                ));
            }
            let compressed_data = &data[input_offset..input_end];
            let src_len = i32::try_from(block_size)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Compressed block too large"))?;

            let remaining = self.uncompressed_size as usize - output_offset;
            let dst_len = std::cmp::min(remaining, self.chunk_size as usize);

            let ret = unsafe {
                Ooz_Decompress(
                    compressed_data.as_ptr(),
                    src_len,
                    output_ptr.add(output_offset),
                    dst_len,
                    0,
                    0,
                    0,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    0,
                )
            };

            if ret != dst_len as i32 {
                println!("Ooz_Decompress FAILED: ret={}, dst_len={}", ret, dst_len);
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Ooz_Decompress failed: returned {}, expected {}",
                        ret, dst_len
                    ),
                ));
            }

            input_offset = input_end;
            output_offset += dst_len;
        }

        output.truncate(size);
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decompress_from_slice_rejects_truncated_block_payload() {
        let bundle = Bundle {
            uncompressed_size: 1,
            total_payload_size: 0,
            head_payload_size: 0,
            first_file_encode: 0,
            uncompressed_size2: 0,
            total_payload_size2: 0,
            block_count: 1,
            chunk_size: 1,
            block_sizes: vec![4],
            data_offset: 2,
        };

        let err = bundle.decompress_from_slice(&[0, 0, 1]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }
}
