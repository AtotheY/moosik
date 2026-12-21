//! Minimal protobuf field readers for Spotify's binary endpoints.
//!
//! Spotify's extended-metadata replies and license bodies are protobuf without a
//! generated schema in this crate, so the few messages it needs are read with these
//! helpers. Unknown fields are skipped, which keeps the readers tolerant of new
//! versions upstream.

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
    Fixed,
}
pub(crate) fn varint(input: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = input.split_first()?;
        *input = rest;
        if shift == 63 && byte > 1 {
            return None;
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Some(value);
        }
    }
    None
}

fn take<'a>(input: &mut &'a [u8], size: usize) -> Option<&'a [u8]> {
    let (data, rest) = input.split_at_checked(size)?;
    *input = rest;
    Some(data)
}

pub(crate) fn field(mut input: &[u8], wanted: u64) -> Option<Field<'_>> {
    let mut found = None;
    while !input.is_empty() {
        let tag = varint(&mut input)?;
        let number = tag >> 3;
        if number == 0 || number > 0x1fff_ffff {
            return None;
        }
        let value = match tag & 7 {
            0 => Field::Number(varint(&mut input)?),
            1 => {
                take(&mut input, 8)?;
                Field::Fixed
            }
            2 => {
                let size = usize::try_from(varint(&mut input)?).ok()?;
                Field::Bytes(take(&mut input, size)?)
            }
            5 => {
                take(&mut input, 4)?;
                Field::Fixed
            }
            _ => return None,
        };
        if number == wanted {
            found = Some(value);
        }
    }
    found
}

pub(crate) fn message(input: &[u8], number: u64) -> Option<&[u8]> {
    match field(input, number)? {
        Field::Bytes(data) => Some(data),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_round_trip_through_the_readers() {
        let raw = [0x80u8, 0x02];
        assert_eq!(varint(&mut &raw[..]), Some(256));
        let mut body = vec![0x20];
        body.extend_from_slice(&[0x99, 0x09]);
        assert_eq!(field(&body, 4), Some(Field::Number(1177)));
        assert!(field(&body, 9).is_none());
    }
}
