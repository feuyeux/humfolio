//! Symphonia 0.5 decodes the entire AAC media track, including encoder
//! priming. A single rate-1 ISO BMFF edit identifies the presentation interval.
//! Never infer a delay from a file extension, encoder name or silent prefix.
use super::*;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;

fn invalid() -> HumfolioError {
    HumfolioError::new(
        ErrorCode::UnsupportedAudio,
        "unsupported or corrupt MP4 timeline",
    )
}

#[derive(Debug)]
pub(super) struct Edit {
    start: u64,
    duration: u64,
    media_scale: u64,
    movie_scale: u64,
}

impl Edit {
    pub(super) fn interval(&self, rate: u64) -> Result<Range<u64>> {
        let frames = |units: u64, scale: u64| {
            units
                .checked_mul(rate)
                .and_then(|v| v.checked_add(scale / 2))
                .and_then(|v| v.checked_div(scale))
                .ok_or_else(invalid)
        };
        let start = frames(self.start, self.media_scale)?;
        let len = frames(self.duration, self.movie_scale)?;
        Ok(start..start.checked_add(len).ok_or_else(invalid)?)
    }
}

struct Atom(Range<u64>);

impl Atom {
    fn read<const N: usize>(
        &self,
        source: &mut (impl Read + Seek),
        offset: u64,
    ) -> Result<[u8; N]> {
        let start = self.0.start.checked_add(offset).ok_or_else(invalid)?;
        if start.saturating_add(N as u64) > self.0.end {
            return Err(invalid());
        }
        let mut data = [0; N];
        source
            .seek(SeekFrom::Start(start))
            .and_then(|_| source.read_exact(&mut data))
            .map_err(|_| invalid())?;
        Ok(data)
    }

    // Walk siblings only. Bound malformed containers independently of the
    // 50 MiB file cap so empty boxes cannot cause millions of seeks.
    fn find(&self, source: &mut (impl Read + Seek), tag: &[u8; 4]) -> Result<Option<Atom>> {
        let mut cursor = self.0.start;
        for _ in 0..4096 {
            if cursor == self.0.end {
                return Ok(None);
            }
            let rest = Atom(cursor..self.0.end);
            let length = u32::from_be_bytes(rest.read(source, 0)?);
            let name = rest.read::<4>(source, 4)?;
            let (header, size) = match length {
                0 => (8, self.0.end - cursor),
                1 => (16, u64::from_be_bytes(rest.read(source, 8)?)),
                _ => (8, u64::from(length)),
            };
            if size < header || size > self.0.end - cursor {
                return Err(invalid());
            }
            if &name == tag {
                return Ok(Some(Atom(cursor + header..cursor + size)));
            }
            cursor += size;
        }
        Err(invalid())
    }

    fn require(&self, source: &mut (impl Read + Seek), tag: &[u8; 4]) -> Result<Atom> {
        self.find(source, tag)?.ok_or_else(invalid)
    }

    fn scale(&self, source: &mut (impl Read + Seek)) -> Result<u64> {
        let offset = match self.read::<1>(source, 0)?[0] {
            0 => 12,
            1 => 20,
            _ => return Err(invalid()),
        };
        Ok(u64::from(u32::from_be_bytes(self.read(source, offset)?)))
    }
}

/// Only compensate unambiguous, single audio track M4A files. Complex
/// timelines require the explicitly permitted compatibility decoder.
pub(super) fn edit(source: &mut (impl Read + Seek), len: u64) -> Result<Option<Edit>> {
    let file = Atom(0..len);
    if len < 8 || &file.read::<4>(source, 4)? != b"ftyp" {
        return Ok(None);
    }
    let moov = file.require(source, b"moov")?;
    let track = moov.require(source, b"trak")?;
    if Atom(track.0.end..moov.0.end)
        .find(source, b"trak")?
        .is_some()
    {
        return Err(invalid());
    }
    let Some(edts) = track.find(source, b"edts")? else {
        return Ok(None);
    };
    let elst = edts.require(source, b"elst")?;
    let mdia = track.require(source, b"mdia")?;
    if &mdia.require(source, b"hdlr")?.read::<4>(source, 8)? != b"soun"
        || u32::from_be_bytes(elst.read(source, 4)?) != 1
    {
        return Err(invalid());
    }
    let (duration, start, rate_offset) = match elst.read::<1>(source, 0)?[0] {
        0 => (
            u64::from(u32::from_be_bytes(elst.read(source, 8)?)),
            i64::from(i32::from_be_bytes(elst.read(source, 12)?)),
            16,
        ),
        1 => (
            u64::from_be_bytes(elst.read(source, 8)?),
            i64::from_be_bytes(elst.read(source, 16)?),
            24,
        ),
        _ => return Err(invalid()),
    };
    if duration == 0 || elst.read::<4>(source, rate_offset)? != [0, 1, 0, 0] {
        return Err(invalid());
    }
    let movie_scale = moov.require(source, b"mvhd")?.scale(source)?;
    let media_scale = mdia.require(source, b"mdhd")?.scale(source)?;
    Ok(Some(Edit {
        duration,
        start: u64::try_from(start).map_err(|_| invalid())?,
        movie_scale,
        media_scale,
    }))
}
