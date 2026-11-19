//! A protobuf message written as the SDK's generated code writes it, so that the same value is
//! the same bytes whichever wrote it: a component's bytes are what is compared with the last
//! sent, and what breaks a tie between two writers.
//!
//! The choices that are the generated code's: fields in the order of their numbers; a field
//! that is not `optional` left out at its default (0, an empty text, `false`), and an
//! `optional` one written whenever it is there; a packed list written even when empty.

const VARINT: u32 = 0;
const DELIMITED: u32 = 2;
const FIXED32: u32 = 5;

pub(crate) struct Writer<'a>(pub &'a mut Vec<u8>);

impl Writer<'_> {
    fn varint(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.0.push(value as u8 | 0x80);
            value >>= 7;
        }
        self.0.push(value as u8);
    }

    fn tag(&mut self, field: u32, wire: u32) {
        self.varint(u64::from(field << 3 | wire));
    }

    /// An enum or a whole number that is left out at 0.
    pub fn int(&mut self, field: u32, value: i32) {
        if value != 0 {
            self.int_always(field, value);
        }
    }

    /// A whole number that is never below 0, left out at 0.
    pub fn unsigned(&mut self, field: u32, value: u32) {
        if value != 0 {
            self.tag(field, VARINT);
            self.varint(u64::from(value));
        }
    }

    /// An `optional` enum or whole number. A negative one is ten bytes: its sign carried out
    /// to 64 bits.
    pub fn int_always(&mut self, field: u32, value: i32) {
        self.tag(field, VARINT);
        self.varint(i64::from(value) as u64);
    }

    /// A number that is left out at 0. Not at NaN, which is not 0.
    pub fn float(&mut self, field: u32, value: f32) {
        if value != 0.0 {
            self.float_always(field, value);
        }
    }

    /// As `float`, for a number worked out in double precision: it is left out when that is
    /// 0, and not when only its rounding is.
    pub fn rounded(&mut self, field: u32, value: f64) {
        if value != 0.0 {
            self.float_always(field, value as f32);
        }
    }

    pub fn float_always(&mut self, field: u32, value: f32) {
        self.tag(field, FIXED32);
        // one NaN, whatever arithmetic made it
        let value = if value.is_nan() { f32::NAN } else { value };
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    pub fn flag(&mut self, field: u32, value: bool) {
        if value {
            self.flag_always(field, value);
        }
    }

    pub fn flag_always(&mut self, field: u32, value: bool) {
        self.tag(field, VARINT);
        self.0.push(value as u8);
    }

    pub fn text(&mut self, field: u32, value: &str) {
        if !value.is_empty() {
            self.text_always(field, value);
        }
    }

    pub fn text_always(&mut self, field: u32, value: &str) {
        self.tag(field, DELIMITED);
        self.varint(value.len() as u64);
        self.0.extend_from_slice(value.as_bytes());
    }

    /// A message inside this one, or a packed list: whatever `body` writes, behind its length.
    pub fn nested(&mut self, field: u32, body: impl FnOnce(&mut Writer)) {
        self.tag(field, DELIMITED);
        let at = self.0.len();
        // room for a length under 128, which nearly every one is
        self.0.push(0);
        body(self);
        let length = self.0.len() - at - 1;
        if length < 0x80 {
            self.0[at] = length as u8;
            return;
        }
        let mut prefix = Vec::with_capacity(4);
        Writer(&mut prefix).varint(length as u64);
        self.0.splice(at..=at, prefix);
    }

    pub fn floats(&mut self, field: u32, values: &[f32]) {
        self.nested(field, |writer| {
            for value in values {
                let value = if value.is_nan() { f32::NAN } else { *value };
                writer.0.extend_from_slice(&value.to_le_bytes());
            }
        });
    }
}
