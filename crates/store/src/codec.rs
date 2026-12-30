use anyhow::{ensure, Context, Result};
use std::cell::RefCell;
use zstd::bulk::{Compressor, Decompressor};

const MAX_SIZE: usize = 1 << 30;
const LEVEL: i32 = 19;

pub(crate) struct Codec {
    encoder: RefCell<Option<Compressor<'static>>>,
    decoder: RefCell<Decompressor<'static>>,
}

impl Codec {
    pub fn new() -> Result<Self> {
        Ok(Self {
            encoder: RefCell::new(None),
            decoder: RefCell::new(Decompressor::new()?),
        })
    }

    #[cfg(feature = "write")]
    pub fn pack(&self, plain: &[u8]) -> Result<Vec<u8>> {
        ensure!(plain.len() <= MAX_SIZE, "archive record too large");
        let mut encoder = self.encoder.borrow_mut();
        if encoder.is_none() {
            let mut compressor = Compressor::new(LEVEL)?;
            compressor.include_checksum(true)?;
            *encoder = Some(compressor);
        }
        Ok(encoder.as_mut().unwrap().compress(plain)?)
    }

    pub fn unpack(&self, bytes: &[u8]) -> Result<Vec<u8>> {
        let size = zstd::zstd_safe::get_frame_content_size(bytes)
            .ok()
            .flatten()
            .context("invalid frame")?;
        ensure!(
            size <= MAX_SIZE as u64 && bytes.get(4).is_some_and(|x| x & 4 != 0),
            "invalid archive frame"
        );
        let plain = self.decoder.borrow_mut().decompress(bytes, size as usize)?;
        ensure!(plain.len() as u64 == size, "truncated frame");
        Ok(plain)
    }
}
