//! Bounded reader for the protobuf wire types used by the exporter.
use super::Result;
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
enum Field<'a> {
    Int(u64),
    Bytes(&'a [u8]),
    Float(f32),
}
pub(super) struct Message<'a>(BTreeMap<u32, Vec<Field<'a>>>);

fn varint(input: &mut &[u8]) -> Result<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, tail) = input.split_first().ok_or("truncated protobuf integer")?;
        *input = tail;
        if shift == 63 && byte > 1 {
            return Err("protobuf integer overflow".into());
        }
        value |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Ok(value);
        }
    }
    Err("protobuf integer overflow".into())
}
fn take<'a>(input: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (head, tail) = input
        .split_at_checked(n)
        .ok_or("truncated protobuf field")?;
    *input = tail;
    Ok(head)
}
impl<'a> Message<'a> {
    pub fn parse(mut input: &'a [u8], allowed: &[u32]) -> Result<Self> {
        let mut fields = BTreeMap::<_, Vec<_>>::new();
        while !input.is_empty() {
            let tag = varint(&mut input)?;
            let id = u32::try_from(tag >> 3).map_err(|_| "invalid protobuf tag")?;
            if !allowed.contains(&id) {
                return Err(format!("unsupported protobuf field {id}"));
            }
            let field = match tag & 7 {
                0 => Field::Int(varint(&mut input)?),
                2 => {
                    let len = usize::try_from(varint(&mut input)?).map_err(|_| "invalid length")?;
                    Field::Bytes(take(&mut input, len)?)
                }
                5 => Field::Float(f32::from_le_bytes(take(&mut input, 4)?.try_into().unwrap())),
                _ => return Err("unsupported protobuf wire type".into()),
            };
            let entries = fields.entry(id).or_default();
            if entries.len() >= 16384 {
                return Err("too many repeated protobuf fields".into());
            }
            entries.push(field)
        }
        Ok(Self(fields))
    }
    fn fields(&self, id: u32) -> &[Field<'a>] {
        self.0.get(&id).map(Vec::as_slice).unwrap_or_default()
    }
    pub fn has(&self, id: u32) -> bool {
        self.0.contains_key(&id)
    }
    pub fn bytes(&self, id: u32) -> Result<Vec<&'a [u8]>> {
        self.fields(id)
            .iter()
            .map(|f| match f {
                Field::Bytes(b) => Ok(*b),
                _ => Err("expected bytes".into()),
            })
            .collect()
    }
    pub fn one(&self, id: u32) -> Result<&'a [u8]> {
        match self.fields(id) {
            [Field::Bytes(b)] => Ok(b),
            _ => Err(format!("expected one bytes field {id}")),
        }
    }
    pub fn string(&self, id: u32) -> Result<&'a str> {
        std::str::from_utf8(self.one(id)?).map_err(|_| "invalid UTF-8".into())
    }
    pub fn int(&self, id: u32) -> Result<i64> {
        match self.fields(id) {
            [Field::Int(i)] => Ok(*i as i64),
            _ => Err(format!("expected one integer field {id}")),
        }
    }
    pub fn ints(&self, id: u32) -> Result<Vec<i64>> {
        let mut out = Vec::new();
        for field in self.fields(id) {
            if out.len() >= 16384 {
                return Err("oversized numeric list".into());
            }
            match field {
                Field::Int(i) => out.push(*i as i64),
                &Field::Bytes(mut b) => {
                    while !b.is_empty() {
                        if out.len() >= 16384 {
                            return Err("oversized integer list".into());
                        }
                        out.push(varint(&mut b)? as i64)
                    }
                }
                _ => return Err("expected integers".into()),
            }
        }
        Ok(out)
    }
    pub fn floats(&self, id: u32) -> Result<Vec<f32>> {
        let mut out = Vec::new();
        for field in self.fields(id) {
            if out.len() >= 16384 {
                return Err("oversized numeric list".into());
            }
            match field {
                Field::Float(x) => out.push(*x),
                Field::Bytes(b) if b.len() % 4 == 0 && out.len() + b.len() / 4 <= 16384 => {
                    out.extend(b.as_chunks::<4>().0.iter().copied().map(f32::from_le_bytes))
                }
                _ => return Err("invalid float list".into()),
            }
        }
        if out.iter().any(|x| !x.is_finite()) {
            return Err("nonfinite ONNX constant".into());
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounds_combined_packed_and_unpacked_lists() {
        for float in [false, true] {
            let width = if float { 4 } else { 1 };
            let len = 16384 * width;
            let mut packed = vec![10, 128, 128, (len >> 14) as u8];
            packed.resize(packed.len() + len, 0);
            let unpacked = if float {
                vec![13, 0, 0, 0, 0]
            } else {
                vec![8, 0]
            };
            for bytes in [
                [packed.as_slice(), unpacked.as_slice()].concat(),
                [unpacked.as_slice(), packed.as_slice()].concat(),
            ] {
                let message = Message::parse(&bytes, &[1]).unwrap();
                if float {
                    assert!(message.floats(1).is_err())
                } else {
                    assert!(message.ints(1).is_err())
                }
            }
            let message = Message::parse(&packed, &[1]).unwrap();
            if float {
                assert_eq!(message.floats(1).unwrap().len(), 16384)
            } else {
                assert_eq!(message.ints(1).unwrap().len(), 16384)
            }
        }
    }
}
