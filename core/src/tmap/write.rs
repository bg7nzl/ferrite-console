//! The writer's `MAP_WRITE` payloads (`docs/TMAP_FORMAT.md` §4, `APRS_MAP_V2_DESIGN.md` §10). An image is sent
//! with `BEGIN`, then every `PROGRAM` piece from offset 64 to `total_len`, then `FINISH` carrying the header; the
//! radio checks the whole image's CRC before it programs the header.

use crate::firmware::crc32;
use crate::tmap::format::{Header, HEADER_LEN, VERSION};
use ferrite_core::link::map::{BEGIN, FINISH, PROGRAM, PROGRAM_MAX};

/// One packed image ready to send over `MAP_WRITE`: its bytes, its generation and the pieces covering `[64, total)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WritePlan {
    image: Vec<u8>,
    generation: u32,
    crc: u32,
}

impl WritePlan {
    /// Checks the image's own header and that `total_len` matches its bytes.
    pub fn new(image: &[u8], generation: u32) -> Result<WritePlan, String> {
        let header = Header::decode(image).map_err(|e| format!("map image: {e}"))?;
        if header.total_len as usize != image.len() {
            return Err(format!(
                "map image: header says total_len {} but the bytes are {}",
                header.total_len,
                image.len()
            ));
        }
        Ok(WritePlan { image: image.to_vec(), generation, crc: crc32(image) })
    }

    /// CRC-32/ISO-HDLC over the whole image (the header included).
    pub fn image_crc(&self) -> u32 {
        self.crc
    }

    pub fn total_len(&self) -> u32 {
        self.image.len() as u32
    }

    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// The image bytes, for the read-back comparison.
    pub fn image(&self) -> &[u8] {
        &self.image
    }

    /// The 64-byte pieces covering `[64, total_len)`: the header bytes go in `FINISH` instead.
    pub fn chunks(&self) -> usize {
        (self.image.len() - HEADER_LEN as usize).div_ceil(PROGRAM_MAX)
    }

    /// `BEGIN`: version, total length, generation and the image's CRC-32.
    pub fn begin(&self) -> Vec<u8> {
        let mut p = Vec::with_capacity(14);
        p.push(BEGIN);
        p.push(VERSION as u8);
        p.extend_from_slice(&self.total_len().to_le_bytes());
        p.extend_from_slice(&self.generation.to_le_bytes());
        p.extend_from_slice(&self.crc.to_le_bytes());
        p
    }

    /// `PROGRAM` piece `i`: its offset and up to 64 bytes (the last piece may be shorter).
    pub fn program(&self, i: usize) -> Vec<u8> {
        let start = HEADER_LEN as usize + i * PROGRAM_MAX;
        let end = (start + PROGRAM_MAX).min(self.image.len());
        let bytes = &self.image[start..end];
        let mut p = Vec::with_capacity(5 + bytes.len());
        p.push(PROGRAM);
        p.extend_from_slice(&(start as u32).to_le_bytes());
        p.extend_from_slice(bytes);
        p
    }

    /// `FINISH`: the image's 64-byte header, programmed only after the radio's CRC check passes.
    pub fn finish(&self) -> Vec<u8> {
        let mut p = Vec::with_capacity(1 + HEADER_LEN as usize);
        p.push(FINISH);
        p.extend_from_slice(&self.image[..HEADER_LEN as usize]);
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tmap::pack::{pack, PackOptions, TileInput};
    use ferrite_core::link::map::MapWrite;

    fn image(generation: u32) -> Vec<u8> {
        let t = TileInput {
            id: "t1".into(),
            roads: vec![3, 0],
            hyda: Vec::new(),
            resa: Vec::new(),
            rail: Vec::new(),
            poi: vec![2, 0, 0, 0],
        };
        pack(&[t], &PackOptions { fonts: None, generation }).unwrap().image
    }

    #[test]
    fn payloads_parse_and_carry_the_image_fields() {
        let img = image(7);
        let plan = WritePlan::new(&img, 8).unwrap();
        let crc = plan.image_crc();
        assert_eq!(crc, crc32(&img));
        assert_eq!(plan.total_len(), img.len() as u32);
        assert_eq!(plan.generation(), 8);

        assert_eq!(
            MapWrite::parse(&plan.begin()).unwrap(),
            MapWrite::Begin { version: VERSION as u8, total_len: img.len() as u32, generation: 8, crc }
        );

        let mut finish_header = [0u8; 64];
        finish_header.copy_from_slice(&img[..64]);
        assert_eq!(MapWrite::parse(&plan.finish()).unwrap(), MapWrite::Finish { header: finish_header });
    }

    #[test]
    fn pieces_cover_the_image_after_the_header_once_in_order() {
        let img = image(1);
        let plan = WritePlan::new(&img, 2).unwrap();
        let tail = img.len() - 64;
        assert_eq!(plan.chunks(), tail.div_ceil(PROGRAM_MAX));
        let mut at = 64usize;
        for i in 0..plan.chunks() {
            let p = plan.program(i);
            let MapWrite::Program { off, len, bytes } = MapWrite::parse(&p).unwrap() else { panic!("not a PROGRAM") };
            let n = len as usize;
            assert!((1..=PROGRAM_MAX).contains(&n));
            assert_eq!(off as usize, at);
            assert_eq!(p.len(), 5 + n);
            assert_eq!(&bytes[..n], &img[at..at + n]);
            assert!(bytes[n..].iter().all(|&b| b == 0xFF), "unused bytes are erased flash");
            at += n;
        }
        assert_eq!(at, img.len());
        // A short last piece is not padded in the payload.
        let last = plan.program(plan.chunks() - 1);
        assert_eq!(last.len() - 5, ((tail - 1) % PROGRAM_MAX) + 1);
        assert!(plan.chunks() > 1, "the image has many 64-byte pieces");
    }

    #[test]
    fn a_truncated_or_malformed_image_is_refused() {
        let img = image(1);
        let short = &img[..img.len() - 4];
        let err = WritePlan::new(short, 1).unwrap_err();
        assert!(err.contains("total_len"), "{err}");
        assert!(WritePlan::new(&img[..32], 1).is_err());
        let mut bad = img.clone();
        bad[0] = b'X';
        assert!(WritePlan::new(&bad, 1).is_err());
    }
}
