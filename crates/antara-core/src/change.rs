//! Change records: the one form in which drivers report differences.
//!
//! `diff`, `log --item`, `blame` and later `merge` all work on these records;
//! human, JSON and agent output only render them.
//!
//! Stored as CBOR maps. Key numbers are permanent, as for objects:
//!
//! | Key | Field | Key | Field |
//! | --- | --- | --- | --- |
//! | 0 | kind | 7 | old value |
//! | 1 | class | 8 | new value |
//! | 2 | file | 9 | matched without an ID |
//! | 3 | object ID | 10 | ID on the old side, if another |
//! | 4 | object kind | 11 | IDs of objects this one depends on |
//! | 5 | display name | 12 | display name on the old side, if another |
//! | 6 | field | 13 | IDs of objects this change also belongs to |

use crate::cbor::{Map, Value};

/// What happened to an object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// It exists only on the new side.
    Add = 1,
    /// It exists only on the old side.
    Delete = 2,
    /// One field has another value.
    Modify = 3,
    /// The display name changed, the identity did not.
    Rename = 4,
    /// A computed result changed, not a stored field.
    Derived = 5,
}

/// How much a change matters, most important first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    /// It changes what is built or how it works.
    Functional = 1,
    /// It moves something without changing its function.
    Placement = 2,
    /// It only shows in the drawing.
    Cosmetic = 3,
    /// It has no effect on the design.
    Metadata = 4,
}

impl Kind {
    /// All kinds.
    pub const ALL: [Kind; 5] = [
        Kind::Add,
        Kind::Delete,
        Kind::Modify,
        Kind::Rename,
        Kind::Derived,
    ];

    /// The name used in JSON.
    pub fn name(self) -> &'static str {
        ["add", "delete", "modify", "rename", "derived"][self as usize - 1]
    }
}

impl Class {
    /// All classes.
    pub const ALL: [Class; 4] = [
        Class::Functional,
        Class::Placement,
        Class::Cosmetic,
        Class::Metadata,
    ];

    /// The name used in output and on the command line.
    pub fn name(self) -> &'static str {
        ["functional", "placement", "cosmetic", "metadata"][self as usize - 1]
    }
}

/// The value of a field.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Field {
    /// Any text.
    Text(String),
    /// Yes or no.
    Bool(bool),
    /// A count.
    Int(i64),
    /// Nanometres.
    Length(i64),
    /// Position in nanometres; y grows downwards.
    Point(i64, i64),
    /// Thousandths of a degree.
    Angle(i64),
    /// Square micrometres.
    Area(i64),
    /// Thousandths of a cubic millimetre.
    Volume(i64),
    /// Several texts.
    List(Vec<String>),
    /// Stands for something too long to show; only good for comparing.
    Digest(String),
}

impl Field {
    /// Whether two values mean the same. Lengths may differ by 1 nm, because
    /// tools round when they convert units.
    pub fn same(&self, other: &Field) -> bool {
        let near = |a: &i64, b: &i64| a.abs_diff(*b) <= 1;
        match (self, other) {
            (Field::Length(a), Field::Length(b)) | (Field::Angle(a), Field::Angle(b)) => near(a, b),
            (Field::Point(ax, ay), Field::Point(bx, by)) => near(ax, bx) && near(ay, by),
            _ => self == other,
        }
    }

    pub(crate) fn to_cbor(&self) -> Value {
        let (tag, value) = match self {
            Field::Text(s) => (0, Value::Text(s.clone())),
            Field::Bool(b) => (1, Value::Bool(*b)),
            Field::Int(n) => (2, Value::Int(*n)),
            Field::Length(n) => (3, Value::Int(*n)),
            Field::Point(x, y) => (4, Value::Array(vec![Value::Int(*x), Value::Int(*y)])),
            Field::Angle(n) => (5, Value::Int(*n)),
            Field::Area(n) => (6, Value::Int(*n)),
            Field::List(items) => (7, texts(items)),
            Field::Digest(s) => (8, Value::Text(s.clone())),
            Field::Volume(n) => (9, Value::Int(*n)),
        };
        Value::Array(vec![Value::Int(tag), value])
    }

    pub(crate) fn from_cbor(value: &Value) -> Option<Field> {
        let [tag, value] = value.as_array()? else {
            return None;
        };
        Some(match tag.as_int()? {
            0 => Field::Text(value.as_text()?.to_owned()),
            1 => Field::Bool(matches!(value, Value::Bool(true))),
            2 => Field::Int(value.as_int()?),
            3 => Field::Length(value.as_int()?),
            4 => match value.as_array()? {
                [x, y] => Field::Point(x.as_int()?, y.as_int()?),
                _ => return None,
            },
            5 => Field::Angle(value.as_int()?),
            6 => Field::Area(value.as_int()?),
            7 => Field::List(read_texts(value)?),
            8 => Field::Digest(value.as_text()?.to_owned()),
            9 => Field::Volume(value.as_int()?),
            _ => return None,
        })
    }
}

fn texts(items: &[String]) -> Value {
    Value::Array(items.iter().map(|s| s.as_str().into()).collect())
}

fn read_texts(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|v| v.as_text().map(str::to_owned))
        .collect()
}

/// One difference between two states of a design.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// What happened.
    pub kind: Kind,
    /// How much it matters.
    pub class: Class,
    /// Path of the design file.
    pub file: String,
    /// Stable identity within the file.
    pub object: String,
    /// Type of the object, such as `symbol`.
    pub object_kind: String,
    /// What people call the object, such as `R12`.
    pub name: String,
    /// Name on the old side, if it was another.
    pub old_name: Option<String>,
    /// The field that changed.
    pub field: Option<String>,
    /// Value on the old side.
    pub old: Option<Field>,
    /// Value on the new side.
    pub new: Option<Field>,
    /// Whether the two sides were matched by name or position, not by ID.
    pub probable: bool,
    /// Identity on the old side, if it was another.
    pub old_object: Option<String>,
    /// Objects that this one depends on. Only merging uses them.
    pub reads: Vec<String>,
    /// Identities or names of other objects whose history this belongs to,
    /// such as the symbols on a net.
    pub about: Vec<String>,
}

impl Record {
    /// A record without a field or values.
    pub fn new(
        kind: Kind,
        class: Class,
        file: &str,
        object: &str,
        object_kind: &str,
        name: &str,
    ) -> Record {
        Record {
            kind,
            class,
            file: file.into(),
            object: object.into(),
            object_kind: object_kind.into(),
            name: name.into(),
            old_name: None,
            field: None,
            old: None,
            new: None,
            probable: false,
            old_object: None,
            reads: vec![],
            about: vec![],
        }
    }

    /// Adds a field with its old and new value.
    pub fn with(mut self, field: &str, old: Option<Field>, new: Option<Field>) -> Record {
        self.field = Some(field.into());
        self.old = old;
        self.new = new;
        self
    }

    /// Encodes the record for storage.
    pub fn to_cbor(&self) -> Value {
        let mut map = Map::from([
            (0, Value::Int(self.kind as i64)),
            (1, Value::Int(self.class as i64)),
            (2, self.file.as_str().into()),
            (3, self.object.as_str().into()),
            (4, self.object_kind.as_str().into()),
            (5, self.name.as_str().into()),
        ]);
        let mut put = |key, value: Option<Value>| {
            if let Some(value) = value {
                map.insert(key, value);
            }
        };
        let list = |items: &Vec<String>| (!items.is_empty()).then(|| texts(items));
        put(6, self.field.as_deref().map(Value::from));
        put(7, self.old.as_ref().map(Field::to_cbor));
        put(8, self.new.as_ref().map(Field::to_cbor));
        put(9, self.probable.then_some(Value::Bool(true)));
        put(10, self.old_object.as_deref().map(Value::from));
        put(11, list(&self.reads));
        put(12, self.old_name.as_deref().map(Value::from));
        put(13, list(&self.about));
        Value::Map(map)
    }

    /// Decodes a stored record.
    pub fn from_cbor(value: &Value) -> Option<Record> {
        let Value::Map(map) = value else { return None };
        let text = |key| map.get(&key).and_then(Value::as_text).map(str::to_owned);
        let number = |key| map.get(&key).and_then(Value::as_int);
        let list = |key| map.get(&key).map_or(Some(vec![]), read_texts);
        let field = |key| match map.get(&key) {
            Some(value) => Field::from_cbor(value).map(Some),
            None => Some(None),
        };
        Some(Record {
            kind: Kind::ALL
                .into_iter()
                .find(|k| Some(*k as i64) == number(0))?,
            class: Class::ALL
                .into_iter()
                .find(|c| Some(*c as i64) == number(1))?,
            file: text(2)?,
            object: text(3)?,
            object_kind: text(4)?,
            name: text(5)?,
            old_name: text(12),
            field: text(6),
            old: field(7)?,
            new: field(8)?,
            probable: map.contains_key(&9),
            old_object: text(10),
            reads: list(11)?,
            about: list(13)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_survive_storage() {
        let fields = [
            Field::Text("4k7".into()),
            Field::Bool(true),
            Field::Int(-3),
            Field::Length(1_270_000),
            Field::Point(-1, 2),
            Field::Angle(90_000),
            Field::Area(7),
            Field::Volume(-8),
            Field::List(vec!["U1.2".into()]),
            Field::Digest("00ff".into()),
        ];
        for value in fields {
            let mut r = Record::new(Kind::Modify, Class::Placement, "a", "id", "symbol", "R1")
                .with("value", None, Some(value));
            r.old_object = Some("other".into());
            r.about = vec!["R2".into()];
            r.probable = true;
            let bytes = r.to_cbor().encode();
            assert_eq!(Record::from_cbor(&Value::decode(&bytes).unwrap()), Some(r));
        }
    }
}
