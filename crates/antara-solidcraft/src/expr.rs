//! Evaluates parameter expressions such as `2 * wall + 5 mm`.
//!
//! Only to show what a change amounts to. Whatever this does not know for
//! certain has no value, and then only the expression is shown.

use std::collections::BTreeMap;
use std::f64::consts::PI;

const MAX_DEPTH: usize = 32;
const MAX_LEN: usize = 4096;
/// Evaluations for all parameters of a design together. Parameters that each
/// use the one before twice would take for ever.
const MAX_STEPS: usize = 200_000;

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

/// Evaluates all parameters, each in its own unit. Those without a certain
/// value are missing.
pub fn evaluate(params: &BTreeMap<String, Param>) -> BTreeMap<String, f64> {
    let mut all = All {
        params,
        done: BTreeMap::new(),
        steps: 0,
    };
    let value = |name: &String| {
        let value = all.param(name, 0)?;
        let unit = unit(&params[name].unit).map_or(1.0, |u| u.n);
        Some((name.clone(), value.n / unit))
    };
    params.keys().filter_map(value).collect()
}

struct All<'a> {
    params: &'a BTreeMap<String, Param>,
    done: BTreeMap<&'a str, Option<Value>>,
    steps: usize,
}

impl<'a> All<'a> {
    fn param(&mut self, name: &str, depth: usize) -> Option<Value> {
        let (name, param) = self.params.get_key_value(name)?;
        if let Some(done) = self.done.get(name.as_str()) {
            return *done;
        }
        // Also what a parameter that uses itself finds.
        self.done.insert(name, None);
        let value = self.eval(param, depth + 1);
        self.done.insert(name, value);
        value
    }

    fn eval(&mut self, param: &'a Param, depth: usize) -> Option<Value> {
        let own = match param.unit.as_str() {
            "" => Value {
                n: 1.0,
                powers: NUMBER,
            },
            name => unit(name)?,
        };
        let mut parser = Parser {
            tokens: tokens(&param.expr)?,
            at: 0,
            all: self,
            own,
            depth,
        };
        let value = parser.sum()?;
        let done = parser.at == parser.tokens.len();
        let value = parser.fit(value, own.powers);
        (done && value.powers == own.powers && value.n.is_finite()).then_some(value)
    }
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

struct Parser<'p, 'a> {
    tokens: Vec<Token>,
    at: usize,
    all: &'p mut All<'a>,
    /// Unit of the parameter, for numbers without one.
    own: Value,
    depth: usize,
}

impl Parser<'_, '_> {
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
            [1, 0, 0] => 1.0,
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
        self.all.steps += 1;
        self.depth += 1;
        if self.depth > MAX_DEPTH || self.all.steps > MAX_STEPS {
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
                call(&name, x)?
            }
            Token::Name(name) if name == "pi" || name == "PI" => Value {
                n: PI,
                powers: NUMBER,
            },
            Token::Name(name) if unit(&name).is_none() => self.all.param(&name, self.depth)?,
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

fn call(name: &str, x: Value) -> Option<Value> {
    let angle = match x.powers {
        ANGLE => Some(x.n),
        NUMBER => Some(x.n * PI / 180.0),
        _ => None,
    };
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
        evaluate(&list.iter().map(param).collect())
    }

    #[test]
    fn evaluates_expressions_in_the_unit_of_the_parameter() {
        let all = eval(&[
            ("wall", "2.5 mm", "mm"),
            ("d1", "2 * wall + 5", "mm"),
            ("w", "1 in - wall", "in"),
            ("n", "10 mm / wall", ""),
            ("a", "-(90 deg) / 2 + 5", "deg"),
            ("h", "wall * sin(30) + sqrt(wall*wall)", "mm"),
        ]);
        let near = |name: &str, n: f64| assert!((all[name] - n).abs() < 1e-9, "{name} {all:?}");
        near("d1", 10.0);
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
    fn long_chains_end() {
        let mut params = BTreeMap::new();
        for n in 0..5000 {
            let expr = format!("p{} + p{}", n + 1, n + 1);
            let unit = String::new();
            params.insert(format!("p{n}"), Param { expr, unit });
        }
        evaluate(&params);
    }
}
