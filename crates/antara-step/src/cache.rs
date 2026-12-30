//! Keeps a model that was read, because reading a large file takes seconds.
//! It can always be made again, so its layout may change; raise [`NAME`] then.

use std::collections::BTreeMap;

use antara_core::cbor::Value;

use crate::model::{Body, Model, Part, Use};
use crate::shape::{Item, Point};

/// Name of the cache. Another one is needed when the same file would give
/// another model.
pub const NAME: &str = "step-2";

/// The known names in [`Part::info`].
const INFO: [&str; 3] = ["number", "description", "version"];

fn bytes<const N: usize>(all: impl Iterator<Item = [u8; N]>) -> Value {
    Value::Bytes(all.flatten().collect())
}

fn chunks<const N: usize>(value: &Value) -> Option<impl Iterator<Item = [u8; N]> + '_> {
    let (all, rest) = value.as_bytes()?.as_chunks::<N>();
    rest.is_empty().then(|| all.iter().copied())
}

fn floats<const N: usize>(value: &Value) -> Option<[f64; N]> {
    let all: Vec<f64> = chunks(value)?.map(f64::from_le_bytes).collect();
    all.try_into().ok()
}

fn list<T>(all: impl IntoIterator<Item = T>, one: impl FnMut(T) -> Value) -> Value {
    Value::Array(all.into_iter().map(one).collect())
}

fn read_list<T>(value: &Value, one: impl FnMut(&Value) -> Option<T>) -> Option<Vec<T>> {
    value.as_array()?.iter().map(one).collect()
}

fn text(value: &Value) -> Option<String> {
    value.as_text().map(str::to_owned)
}

fn size(value: &Value) -> Option<usize> {
    usize::try_from(value.as_int()?).ok()
}

fn hash(n: u64) -> Value {
    Value::Int(n as i64)
}

fn read_hash(value: &Value) -> Option<u64> {
    value.as_int().map(|n| n as u64)
}

fn body(body: &Body) -> Value {
    let items = &body.items;
    let shape = |i: &Item| ((i.points as u64) << 32 | i.values.len() as u64).to_le_bytes();
    let pair = |a: Value, b: Value| Value::Array(vec![a, b]);
    Value::Array(vec![
        body.name.as_str().into(),
        Value::Bool(body.solid),
        list(&body.kinds, |(k, n)| {
            pair(k.as_str().into(), Value::Int(*n as i64))
        }),
        list(&body.cylinders, |(k, n)| {
            pair(Value::Int(*k), Value::Int(*n as i64))
        }),
        Value::Int(body.faces as i64),
        bytes(body.center.iter().map(|n| n.to_le_bytes())),
        list(&body.style, |(colour, all)| {
            pair(colour.as_str().into(), hash(*all))
        }),
        list(&body.face_styles, |(n, all)| {
            pair(Value::Int(*n as i64), hash(*all))
        }),
        bytes(items.iter().map(|i| i.tag.to_le_bytes())),
        bytes(items.iter().map(shape)),
        bytes(
            items
                .iter()
                .flat_map(|i| &i.values)
                .map(|n| n.to_le_bytes()),
        ),
    ])
}

fn read_body(value: &Value) -> Option<Body> {
    let [
        name,
        solid,
        kinds,
        cylinders,
        faces,
        center,
        style,
        face_styles,
        tags,
        shapes,
        values,
    ] = value.as_array()?
    else {
        return None;
    };
    fn pairs<A, B>(
        value: &Value,
        a: impl Fn(&Value) -> Option<A>,
        b: impl Fn(&Value) -> Option<B>,
    ) -> Option<Vec<(A, B)>> {
        read_list(value, |pair| match pair.as_array()? {
            [x, y] => Some((a(x)?, b(y)?)),
            _ => None,
        })
    }
    let mut values = chunks(values)?.map(f64::from_le_bytes);
    let mut items = Vec::new();
    let mut shapes = chunks(shapes)?.map(u64::from_le_bytes);
    for tag in chunks(tags)?.map(u64::from_le_bytes) {
        let shape = shapes.next()?;
        let (points, len) = ((shape >> 32) as usize, (shape & 0xffff_ffff) as usize);
        let values: Box<[f64]> = values.by_ref().take(len).collect();
        if values.len() != len || points * 3 > len {
            return None;
        }
        items.push(Item {
            tag,
            points,
            values,
        });
    }
    let faces = size(faces)?;
    let center: Point = floats(center)?;
    (faces <= items.len()).then_some(())?;
    Some(Body {
        name: text(name)?,
        solid: *solid == Value::Bool(true),
        kinds: pairs(kinds, text, size)?.into_iter().collect(),
        cylinders: pairs(cylinders, Value::as_int, size)?.into_iter().collect(),
        items,
        faces,
        center,
        style: pairs(style, text, read_hash)?.pop(),
        face_styles: pairs(face_styles, size, read_hash)?.into_iter().collect(),
    })
}

fn part(part: &Part) -> Value {
    let info = |name: &&str| {
        part.info
            .get(name)
            .map_or(Value::Null, |v| v.as_str().into())
    };
    let usage = |u: &Use| {
        let place = u.place.iter().flatten().flatten();
        Value::Array(vec![
            u.name.as_str().into(),
            Value::Int(u.part as i64),
            bytes(place.map(|n| n.to_le_bytes())),
            u.designator.as_str().into(),
            u.description.as_str().into(),
        ])
    };
    Value::Array(vec![
        part.name.as_str().into(),
        list(&INFO, info),
        list(&part.bodies, body),
        list(&part.uses, usage),
    ])
}

fn read_part(value: &Value) -> Option<Part> {
    let [name, info, bodies, uses] = value.as_array()? else {
        return None;
    };
    let info = INFO.into_iter().zip(info.as_array()?);
    let usage = |value: &Value| {
        let [name, part, place, designator, description] = value.as_array()? else {
            return None;
        };
        let place = match place.as_bytes()? {
            [] => None,
            _ => {
                let [a, b, c, d, e, f, g, h, i, x, y, z] = floats(place)?;
                Some([[a, b, c], [d, e, f], [g, h, i], [x, y, z]])
            }
        };
        Some(Use {
            name: text(name)?,
            part: size(part)?,
            place,
            designator: text(designator)?,
            description: text(description)?,
        })
    };
    Some(Part {
        name: text(name)?,
        info: info.filter_map(|(k, v)| Some((k, text(v)?))).collect(),
        bodies: read_list(bodies, read_body)?,
        uses: read_list(uses, usage)?,
    })
}

/// Encodes a model.
pub fn encode(model: &Model) -> Vec<u8> {
    let hashes = |all: &Vec<(u64, u64)>| {
        bytes(
            all.iter()
                .flat_map(|(a, b)| [a.to_le_bytes(), b.to_le_bytes()]),
        )
    };
    let other = |(kind, all): (&String, _)| Value::Array(vec![kind.as_str().into(), hashes(all)]);
    Value::Array(vec![list(&model.parts, part), list(&model.other, other)]).encode()
}

/// Decodes what [`encode`] made; `None` if it is anything else.
pub fn decode(bytes: &[u8]) -> Option<Model> {
    let value = Value::decode(bytes).ok()?;
    let [parts, other] = value.as_array()? else {
        return None;
    };
    let parts = read_list(parts, read_part)?;
    let known = |u: &Use| u.part < parts.len();
    parts
        .iter()
        .flat_map(|p| &p.uses)
        .all(known)
        .then_some(())?;
    let other = read_list(other, |value| {
        let [kind, all] = value.as_array()? else {
            return None;
        };
        let all: Vec<u64> = chunks(all)?.map(u64::from_le_bytes).collect();
        let (pairs, rest) = all.as_chunks::<2>();
        rest.is_empty().then_some(())?;
        Some((text(kind)?, pairs.iter().map(|[a, b]| (*a, *b)).collect()))
    });
    let other: BTreeMap<_, _> = other?.into_iter().collect();
    Some(Model { parts, other })
}
