//! Just enough protobuf to write a few components and read a response by hand. A real SDK
//! would generate these from the protocol.

fn varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

pub fn bytes(out: &mut Vec<u8>, field: u32, value: &[u8]) {
    varint(out, u64::from(field << 3 | 2));
    varint(out, value.len() as u64);
    out.extend_from_slice(value);
}

pub fn float(out: &mut Vec<u8>, field: u32, value: f32) {
    varint(out, u64::from(field << 3 | 5));
    out.extend_from_slice(&value.to_le_bytes());
}

pub enum Field<'a> {
    #[allow(dead_code)]
    Varint(u64),
    Fixed32(u32),
    Bytes(&'a [u8]),
}

/// The fields of one message, in order. Stops at anything malformed.
pub fn fields(mut buffer: &[u8]) -> impl Iterator<Item = (u32, Field<'_>)> {
    fn read_varint(buffer: &mut &[u8]) -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let (&byte, rest) = buffer.split_first()?;
            *buffer = rest;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }
    fn take<'a>(buffer: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
        if buffer.len() < len {
            return None;
        }
        let (head, rest) = buffer.split_at(len);
        *buffer = rest;
        Some(head)
    }
    std::iter::from_fn(move || {
        let key = read_varint(&mut buffer)?;
        let field = (key >> 3) as u32;
        let value = match key & 7 {
            0 => Field::Varint(read_varint(&mut buffer)?),
            1 => {
                take(&mut buffer, 8)?;
                return Some((field, Field::Varint(0)));
            }
            2 => {
                let len = read_varint(&mut buffer)? as usize;
                Field::Bytes(take(&mut buffer, len)?)
            }
            5 => Field::Fixed32(u32::from_le_bytes(take(&mut buffer, 4)?.try_into().ok()?)),
            _ => return None,
        };
        Some((field, value))
    })
}
