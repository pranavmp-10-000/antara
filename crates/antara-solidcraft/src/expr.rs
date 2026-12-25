//! Evaluates parameter expressions such as `2 * wall + 5 mm`.
//!
//! Only to show what a change amounts to. Whatever this does not know for
//! certain has no value, and then only the expression is shown.

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;

const MAX_DEPTH: usize = 32;
const MAX_LEN: usize = 4096;

/// A number with its powers of length, angle and mass. Lengths are in
/// millimetres, angles in radians and masses in grams.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Value {
    n: f64,
    powers: [i32; 3],
}

const NUMBER: [i32; 3] = [0, 0, 0];
const ANGLE: [i32; 3] = [0, 1, 0];

fn unit(name: &str) -> Option<Value> {
    let (n, powers) = match name {
        "mm" => (1.0, [1, 0, 0]),
        "cm" => (10.0, [1, 0, 0]),
        "m" => (1000.0, [1, 0, 0]),
        "um" | "\u{b5}m" | "\u{3bc}m" => (0.001, [1, 0, 0]),
        "in" | "inch" => (25.4, [1, 0, 0]),
        "ft" => (304.8, [1, 0, 0]),
        "deg" => (PI / 180.0, ANGLE),
        "rad" => (1.0, ANGLE),
        "g" => (1.0, [0, 0, 1]),
        "kg" => (1000.0, [0, 0, 1]),
        _ => return None,
    };
    Some(Value { n, powers })
}

/// A parameter as the design states it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    /// The expression.
    pub expr: String,
    /// The unit; empty for a plain number.
    pub unit: String,
}

/// The parameters of a design, evaluated.
#[derive(Debug, Default)]
pub struct Values {
    /// Every parameter, those that others use first.
    pub order: Vec<String>,
    /// The parameters that each one names in its expression.
    pub uses: BTreeMap<String, BTreeSet<String>>,
    /// The value of each in its own unit. Those without a certain value are
    /// missing.
    pub known: BTreeMap<String, f64>,
}

/// Words in a text that could be names of parameters.
pub fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
}

/// Evaluates all parameters of a design whose lengths are in `units`.
pub fn evaluate(params: &BTreeMap<String, Param>, units: &str) -> Values {
    let uses = |param: &Param| -> BTreeSet<String> {
        let names = words(&param.expr).filter(|w| params.contains_key(*w));
        names.map(str::to_owned).collect()
    };
    let uses: BTreeMap<String, BTreeSet<String>> = params
        .iter()
        .map(|(name, param)| (name.clone(), uses(param)))
        .collect();

    // Depth first, without recursion: a chain can be as long as the design.
    let mut order = Vec::new();
    let mut seen = BTreeSet::new();
    for name in params.keys() {
        if !seen.insert(name) {
            continue;
        }
        let mut way = vec![(name, uses[name].iter())];
        while let Some((name, rest)) = way.last_mut() {
            match rest.next() {
                Some(next) if seen.insert(next) => way.push((next, uses[next].iter())),
                Some(_) => {}
                None => {
                    order.push((*name).clone());
                    way.pop();
                }
            }
        }
    }
    let length = unit(units).filter(|u| u.powers == [1, 0, 0]);
    let length = length.map_or(1.0, |u| u.n);
    let mut done: BTreeMap<&str, Value> = BTreeMap::new();
    for name in &order {
        // What uses itself finds no value for that.
        if let Some(value) = eval(&params[name], length, &done) {
            done.insert(name, value);
        }
    }
    let own = |name: &str| unit(&params[name].unit).map_or(1.0, |u| u.n);
    let known = done
        .iter()
        .map(|(name, v)| ((*name).to_owned(), v.n / own(name)));
    Values {
        known: known.collect(),
        uses,
        order,
    }
}

fn eval(param: &Param, length: f64, done: &BTreeMap<&str, Value>) -> Option<Value> {
    let own = match param.unit.as_str() {
        "" => Value {
            n: 1.0,
            powers: NUMBER,
        },
        name => unit(name)?,
    };
    let mut parser = Parser {
        tokens: {
            let text = param.expr.trim_start();
            // An `=` can mark a formula.
            tokens(text.strip_prefix('=').unwrap_or(text))?
        },
        at: 0,
        done,
        own,
        length,
        depth: 0,
    };
    let value = parser.sum()?;
    let done = parser.at == parser.tokens.len();
    let value = parser.fit(value, own.powers);
    (done && value.powers == own.powers && value.n.is_finite()).then_some(value)
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Name(String),
    Sign(char),
}

fn tokens(text: &str) -> Option<Vec<Token>> {
    if text.len() > MAX_LEN {
        return None;
    }
    let mut out = Vec::new();
    let mut rest = text.trim_start();
    while let Some(c) = rest.chars().next() {
        let len = if c.is_ascii_digit() || c == '.' {
            let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.');
            let end = end.unwrap_or(rest.len());
            out.push(Token::Number(rest[..end].parse().ok()?));
            // `1e3`: rare, and `1 e` could be a name.
            if rest[end..].starts_with(['e', 'E', ',']) {
                return None;
            }
            end
        } else if c.is_alphabetic() || c == '_' {
            let end = rest.find(|c: char| !c.is_alphanumeric() && c != '_');
            let end = end.unwrap_or(rest.len());
            out.push(Token::Name(rest[..end].to_owned()));
            end
        } else if "+-*/^()".contains(c) {
            out.push(Token::Sign(c));
            1
        } else {
            return None;
        };
        rest = rest[len..].trim_start();
    }
    Some(out)
}

struct Parser<'a> {
    tokens: Vec<Token>,
    at: usize,
    done: &'a BTreeMap<&'a str, Value>,
    /// Unit of the parameter, for numbers without one.
    own: Value,
    /// Millimetres in the unit of the design.
    length: f64,
    depth: usize,
}

impl Parser<'_> {
    fn sign(&mut self, signs: &str) -> Option<char> {
        match self.tokens.get(self.at) {
            Some(Token::Sign(c)) if signs.contains(*c) => {
                self.at += 1;
                Some(*c)
            }
            _ => None,
        }
    }

    /// Gives a plain number the unit it needs beside a value with `powers`.
    fn fit(&self, value: Value, powers: [i32; 3]) -> Value {
        if value.powers != NUMBER || powers == NUMBER {
            return value;
        }
        let scale = match powers {
            _ if powers == self.own.powers => self.own.n,
            ANGLE => PI / 180.0,
            [1, 0, 0] => self.length,
            _ => f64::NAN,
        };
        Value {
            n: value.n * scale,
            powers,
        }
    }

    fn sum(&mut self) -> Option<Value> {
        let mut a = self.product()?;
        while let Some(sign) = self.sign("+-") {
            let b = self.product()?;
            let (x, y) = (self.fit(a, b.powers), self.fit(b, a.powers));
            if x.powers != y.powers {
                return None;
            }
            let n = if sign == '+' { x.n + y.n } else { x.n - y.n };
            a = Value { n, ..x };
        }
        Some(a)
    }

    fn product(&mut self) -> Option<Value> {
        let mut a = self.factor()?;
        while let Some(sign) = self.sign("*/") {
            let b = self.factor()?;
            // Rounding decides whether SolidCraft takes this for zero.
            if sign == '/' && b.n.abs() < 1e-9 {
                return None;
            }
            let way = if sign == '*' { 1 } else { -1 };
            let mut powers = a.powers;
            for (p, q) in powers.iter_mut().zip(b.powers) {
                *p = p.checked_add(way * q).filter(|p| p.abs() <= 16)?;
            }
            let n = if sign == '*' { a.n * b.n } else { a.n / b.n };
            a = Value { n, powers };
        }
        Some(a)
    }

    fn factor(&mut self) -> Option<Value> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let value = match self.sign("+-") {
            Some(sign) => {
                let v = self.factor()?;
                let n = if sign == '-' { -v.n } else { v.n };
                Value { n, ..v }
            }
            None => self.atom()?,
        };
        self.depth -= 1;
        Some(value)
    }

    fn atom(&mut self) -> Option<Value> {
        let token = self.tokens.get(self.at)?.clone();
        self.at += 1;
        let next = self.tokens.get(self.at).cloned();
        let value = match token {
            // `1/2 in` can be half an inch or its inverse.
            Token::Number(_)
                if matches!(
                    self.tokens.get(self.at..self.at + 3),
                    Some([Token::Sign('/'), Token::Number(_), Token::Name(name)]) if unit(name).is_some()
                ) =>
            {
                return None;
            }
            Token::Number(n) => match next {
                // `10 mm` is one quantity.
                Some(Token::Name(name)) => {
                    self.at += 1;
                    let unit = unit(&name)?;
                    Value {
                        n: n * unit.n,
                        ..unit
                    }
                }
                _ => Value { n, powers: NUMBER },
            },
            Token::Sign('(') => {
                let value = self.sum()?;
                self.sign(")")?;
                value
            }
            Token::Name(name) if next == Some(Token::Sign('(')) => {
                self.at += 1;
                let x = self.sum()?;
                self.sign(")")?;
                call(&name, self.fit(x, NUMBER), &self.fit(x, ANGLE))?
            }
            Token::Name(name) if name == "pi" || name == "PI" => Value {
                n: PI,
                powers: NUMBER,
            },
            Token::Name(name) if unit(&name).is_none() => *self.done.get(name.as_str())?,
            _ => return None,
        };
        // Powers, and products without a sign such as `2 width` or
        // `1/2 in`, have rules of their own.
        match self.tokens.get(self.at) {
            Some(Token::Sign('^' | '(') | Token::Number(_) | Token::Name(_)) => None,
            _ => Some(value),
        }
    }
}

fn call(name: &str, x: Value, angle: &Value) -> Option<Value> {
    let angle = (angle.powers == ANGLE).then_some(angle.n);
    let number = |n| {
        let powers = NUMBER;
        Some(Value { n, powers })
    };
    match name {
        "sin" => number(angle?.sin()),
        "cos" => number(angle?.cos()),
        "tan" => number(angle?.tan()),
        "abs" => Some(Value { n: x.n.abs(), ..x }),
        "sqrt" if x.powers.iter().all(|p| p % 2 == 0) => Some(Value {
            n: x.n.sqrt(),
            powers: x.powers.map(|p| p / 2),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(list: &[(&str, &str, &str)]) -> BTreeMap<String, f64> {
        let param = |(name, expr, unit): &(&str, &str, &str)| {
            let (expr, unit) = (expr.to_string(), unit.to_string());
            (name.to_string(), Param { expr, unit })
        };
        evaluate(&list.iter().map(param).collect(), "in").known
    }

    #[test]
    fn evaluates_expressions_in_the_unit_of_the_parameter() {
        let all = eval(&[
            ("wall", "2.5 mm", "mm"),
            ("d1", "2 * wall + 5", "mm"),
            // As SolidCraft reads them: in the unit of an angle parameter, and
            // in that of the design beside a length.
            ("r", "sin(30) * 1 rad", "rad"),
            ("c", "(10 in + 5) / 1 in", ""),
            ("w", "1 in - wall", "in"),
            ("n", "=10 mm / wall", ""),
            ("a", "-(90 deg) / 2 + 5", "deg"),
            ("h", "wall * sin(30) + sqrt(wall*wall)", "mm"),
        ]);
        let near = |name: &str, n: f64| assert!((all[name] - n).abs() < 1e-9, "{name} {all:?}");
        near("d1", 10.0);
        near("r", 30f64.sin());
        near("c", 15.0);
        near("w", 1.0 - 2.5 / 25.4);
        near("n", 4.0);
        near("a", -40.0);
        near("h", 3.75);
    }

    #[test]
    fn has_no_value_when_in_doubt() {
        let all = eval(&[
            ("loop1", "loop2", "mm"),
            ("loop2", "loop1 + 1", "mm"),
            ("zero", "1 mm / 0", "mm"),
            ("almost", "1 mm / (0.1 + 0.2 - 0.3)", "mm"),
            ("mix", "1 mm + 1 deg", "mm"),
            ("half", "1/2 in", "in"),
            ("sq", "2^3", ""),
            ("open", "(1", ""),
            ("lost", "nothing * 2", "mm"),
            ("area", "2 mm * 2 mm", "mm"),
            ("lbl", "\"text\"", ""),
            ("deep", &"(".repeat(4000), ""),
        ]);
        // `1/2 in` is half an inch, so it must not come out as anything else.
        assert!(all.is_empty(), "{all:?}");
    }

    #[test]
    fn the_length_of_a_chain_does_not_matter() {
        let mut params = BTreeMap::new();
        for n in 0..20_000 {
            // In both directions of the names.
            for (name, next) in [("a", n + 1), ("z", 20_000 - n - 1)] {
                let own = if name == "a" { n } else { 20_000 - n };
                let last = n == 19_999;
                let expr = if last {
                    "3".into()
                } else {
                    format!("{name}{next} + 0")
                };
                let unit = String::new();
                params.insert(format!("{name}{own}"), Param { expr, unit });
            }
        }
        let values = evaluate(&params, "mm");
        assert_eq!(values.known.len(), 40_000);
        assert!(values.known.values().all(|v| *v == 3.0));
    }
}
