//! Evaluator for single rows of the Milestone 3A isolation-forest export.
mod tree;
mod wire;
use std::collections::{BTreeMap, HashMap};
use wire::Message;

type Result<T> = std::result::Result<T, String>;
struct Attributes<'a>(BTreeMap<&'a str, Message<'a>>);
impl<'a> Attributes<'a> {
    fn parse(node: &Message<'a>) -> Result<Self> {
        let mut attrs = BTreeMap::new();
        for b in node.bytes(5)? {
            let m = Message::parse(b, &[1, 3, 4, 7, 8, 9, 20])?;
            if attrs.insert(m.string(1)?, m).is_some() {
                return Err("duplicate node attribute".into());
            }
        }
        Ok(Self(attrs))
    }
    fn take(&mut self, name: &str, kind: i64, field: u32) -> Result<Message<'a>> {
        let m = self
            .0
            .remove(name)
            .ok_or_else(|| format!("missing attribute {name}"))?;
        if m.int(20)? != kind || [3, 4, 7, 8, 9].iter().any(|&f| m.has(f) != (f == field)) {
            return Err(format!("invalid attribute {name}"));
        }
        Ok(m)
    }
    fn integer(&mut self, name: &str) -> Result<i64> {
        self.take(name, 2, 3)?.int(3)
    }
    fn ints(&mut self, name: &str) -> Result<Vec<i64>> {
        self.take(name, 7, 8)?.ints(8)
    }
    fn floats(&mut self, name: &str) -> Result<Vec<f32>> {
        self.take(name, 6, 7)?.floats(7)
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Float,
    Int,
    Bool,
}
#[derive(Clone, Copy, Debug)]
enum Value {
    F(f32),
    I(i64),
    B(bool),
}
impl Value {
    fn kind(self) -> Kind {
        match self {
            Self::F(_) => Kind::Float,
            Self::I(_) => Kind::Int,
            Self::B(_) => Kind::Bool,
        }
    }
    fn float(self) -> Result<f32> {
        if let Self::F(x) = self {
            Ok(x)
        } else {
            Err("expected float".into())
        }
    }
    fn int(self) -> Result<i64> {
        if let Self::I(x) = self {
            Ok(x)
        } else {
            Err("expected int64".into())
        }
    }
}
#[derive(Debug)]
enum Op {
    Constant(Value),
    Tree(Vec<tree::Node>),
    Lookup(usize, BTreeMap<i64, f32>),
    Cast(usize, Kind),
    Copy(usize),
    Log(usize),
    Neg(usize),
    Binary(Binary, usize, usize),
    Sum(Vec<usize>),
}
#[derive(Debug, Clone, Copy)]
enum Binary {
    Add,
    Mul,
    Max,
    Div,
    Pow,
    Equal,
    Greater,
    Less,
}
impl Binary {
    fn run(self, a: Value, b: Value) -> Result<Value> {
        if let (Value::I(a), Value::I(b)) = (a, b) {
            let x = match self {
                Self::Add => a.checked_add(b),
                Self::Mul => a.checked_mul(b),
                _ => None,
            }
            .ok_or("invalid integer arithmetic")?;
            return Ok(Value::I(x));
        }
        let (a, b) = (a.float()?, b.float()?);
        Ok(match self {
            Self::Add => Value::F(a + b),
            Self::Mul => Value::F(a * b),
            Self::Max => Value::F(a.max(b)),
            Self::Div => Value::F(a / b),
            Self::Pow => Value::F(a.powf(b)),
            Self::Equal => Value::B(a == b),
            Self::Greater => Value::B(a > b),
            Self::Less => Value::B(a < b),
        })
    }
}
#[derive(Debug)]
pub(crate) struct Graph {
    ops: Vec<Op>,
    score: usize,
    label: usize,
}
impl Graph {
    pub(crate) fn score(&self, features: &[f32; 12]) -> Result<(f32, i64)> {
        if features.iter().any(|v| !v.is_finite()) {
            return Err("nonfinite feature".into());
        }
        let mut values: Vec<Value> = Vec::with_capacity(self.ops.len());
        for op in &self.ops {
            let value = match op {
                Op::Constant(v) => *v,
                Op::Tree(nodes) => Value::F(tree::evaluate(nodes, features)),
                Op::Copy(i) => values[*i],
                Op::Lookup(i, map) => {
                    Value::F(*map.get(&values[*i].int()?).ok_or("unmapped leaf ID")?)
                }
                Op::Cast(i, to) => match (values[*i], to) {
                    (Value::F(x), Kind::Int)
                        if (-9223372036854775808.0..9223372036854775808.0).contains(&x) =>
                    {
                        Value::I(x as i64)
                    }
                    (Value::B(x), Kind::Int) => Value::I(i64::from(x)),
                    (Value::B(x), Kind::Float) => Value::F(if x { 1.0 } else { 0.0 }),
                    _ => return Err("invalid Cast".into()),
                },
                Op::Log(i) => Value::F(values[*i].float()?.ln()),
                Op::Neg(i) => Value::F(-values[*i].float()?),
                Op::Binary(op, a, b) => op.run(values[*a], values[*b])?,
                Op::Sum(args) => {
                    let mut s = 0.0;
                    for &i in args {
                        s += values[i].float()?
                    }
                    Value::F(s)
                }
            };
            if matches!(value,Value::F(v) if !v.is_finite()) {
                return Err("nonfinite graph result".into());
            }
            values.push(value)
        }
        let score = values[self.score].float()?;
        let label = values[self.label].int()?;
        if label != if score < 0.0 { -1 } else { 1 } {
            return Err("graph label disagrees with score".into());
        }
        Ok((score, label))
    }
}
#[derive(Clone)]
enum Tensor {
    Features,
    Columns(Vec<usize>),
    Indices(Vec<i64>),
    Scalar { slot: usize, kind: Kind, row: bool },
}
impl Tensor {
    fn scalar(&self) -> Result<(usize, Kind, bool)> {
        if let Self::Scalar { slot, kind, row } = self {
            Ok((*slot, *kind, *row))
        } else {
            Err("expected one value per row".into())
        }
    }
    fn typed(&self, k: Kind) -> Result<usize> {
        let (slot, kind, _) = self.scalar()?;
        if kind == k {
            Ok(slot)
        } else {
            Err("unexpected tensor type".into())
        }
    }
}
fn emit(ops: &mut Vec<Op>, op: Op, kind: Kind, row: bool) -> Tensor {
    let slot = ops.len();
    ops.push(op);
    Tensor::Scalar { slot, kind, row }
}
fn initializer(m: &Message, ops: &mut Vec<Op>) -> Result<Tensor> {
    let dims = m.ints(1)?;
    let kind = m.int(2)?;
    let value = match kind {
        1 if matches!(dims.as_slice(), [1] | [1, 1]) && !m.has(7) => {
            let x = if m.has(9) && !m.has(4) {
                f32::from_le_bytes(m.one(9)?.try_into().map_err(|_| "invalid raw float")?)
            } else if !m.has(9) {
                let v = m.floats(4)?;
                let [x] = v[..] else {
                    return Err("invalid float initializer".into());
                };
                x
            } else {
                return Err("conflicting tensor data".into());
            };
            if !x.is_finite() {
                return Err("nonfinite initializer".into());
            }
            Value::F(x)
        }
        7 if !m.has(4) && !m.has(9) => {
            let v = m.ints(7)?;
            if dims != [v.len() as i64] {
                return Err("invalid integer initializer shape".into());
            }
            match v.as_slice() {
                [x] => Value::I(*x),
                _ if matches!(v.len(), 2 | 12) => return Ok(Tensor::Indices(v)),
                _ => return Err("unsupported initializer".into()),
            }
        }
        _ => return Err("unsupported initializer".into()),
    };
    Ok(emit(ops, Op::Constant(value), value.kind(), false))
}
fn signature(b: &[u8], name: &str, kind: i64, width: i64) -> Result<()> {
    let v = Message::parse(b, &[1, 2])?;
    let ty = Message::parse(v.one(2)?, &[1])?;
    let tensor = Message::parse(ty.one(1)?, &[1, 2])?;
    let shape = Message::parse(tensor.one(2)?, &[1])?;
    let dims = shape.bytes(1)?;
    if v.string(1)? != name
        || tensor.int(1)? != kind
        || dims.len() != 2
        || !dims[0].is_empty()
        || Message::parse(dims[1], &[1])?.int(1)? != width
    {
        return Err(format!("invalid signature for {name}"));
    }
    Ok(())
}
fn compile(node: &Message, args: &[&Tensor], ops: &mut Vec<Op>) -> Result<Tensor> {
    let name = node.string(4)?;
    let domain = if node.has(7) { node.string(7)? } else { "" };
    let mut attrs = Attributes::parse(node)?;
    let expected = if matches!(name, "TreeEnsembleRegressor" | "LabelEncoder") {
        "ai.onnx.ml"
    } else {
        ""
    };
    if domain != expected {
        return Err(format!("unsupported domain for {name}"));
    }
    let t = match (name, args) {
        ("Gather", [Tensor::Features, Tensor::Indices(indices)])
            if attrs.integer("axis")? == 1 && indices.len() == 12 =>
        {
            let mut columns = Vec::new();
            for &i in indices {
                if !(0..12).contains(&i) {
                    return Err("invalid Gather index".into());
                }
                columns.push(i as usize)
            }
            Tensor::Columns(columns)
        }
        ("TreeEnsembleRegressor", [Tensor::Columns(columns)]) => emit(
            ops,
            Op::Tree(tree::decode(&mut attrs, columns)?),
            Kind::Float,
            true,
        ),
        ("LabelEncoder", [input]) => {
            let i = input.typed(Kind::Int)?;
            let keys = attrs.ints("keys_int64s")?;
            let vals = attrs.floats("values_floats")?;
            let count = keys.len();
            if count != vals.len() {
                return Err("invalid LabelEncoder table".into());
            }
            let table: BTreeMap<_, _> = keys.into_iter().zip(vals).collect();
            if table.len() != count {
                return Err("duplicate LabelEncoder key".into());
            }
            // The exporter encodes the leaf index returned by this specific tree.
            let Some(Op::Cast(source, Kind::Int)) = ops.get(i) else {
                return Err("expected cast leaf index".into());
            };
            let Some(Op::Tree(nodes)) = ops.get(*source) else {
                return Err("expected tree leaf index".into());
            };
            for node in nodes {
                if let tree::Node::Leaf(w) = node
                    && (w.fract() != 0.0
                        || *w < 0.0
                        || *w >= nodes.len() as f32
                        || !table.contains_key(&(*w as i64)))
                {
                    return Err("unmapped tree leaf".into());
                }
            }
            emit(ops, Op::Lookup(i, table), Kind::Float, true)
        }
        ("Cast", [x]) => {
            let (i, kind, row) = x.scalar()?;
            let to = match (kind, attrs.integer("to")?) {
                (Kind::Bool, 1) => Kind::Float,
                (Kind::Bool | Kind::Float, 7) => Kind::Int,
                _ => return Err("unsupported Cast types".into()),
            };
            emit(ops, Op::Cast(i, to), to, row)
        }
        ("Reshape", [x, Tensor::Indices(shape)])
            if shape == &[-1, 1] && attrs.integer("allowzero")? == 0 =>
        {
            let (i, k, row) = x.scalar()?;
            emit(ops, Op::Copy(i), k, row)
        }
        ("Log" | "Neg", [x]) => {
            let i = x.typed(Kind::Float)?;
            emit(
                ops,
                if name == "Log" {
                    Op::Log(i)
                } else {
                    Op::Neg(i)
                },
                Kind::Float,
                x.scalar()?.2,
            )
        }
        ("Sum", args) if !args.is_empty() => {
            let ids = args
                .iter()
                .map(|x| x.typed(Kind::Float))
                .collect::<Result<Vec<_>>>()?;
            let row = args
                .iter()
                .any(|x| matches!(x, Tensor::Scalar { row: true, .. }));
            emit(ops, Op::Sum(ids), Kind::Float, row)
        }
        (name, [a, b]) => {
            let (i, k, r) = a.scalar()?;
            let j = b.typed(k)?;
            let op = match (name, k) {
                ("Add", Kind::Float | Kind::Int) => Binary::Add,
                ("Mul", Kind::Float | Kind::Int) => Binary::Mul,
                ("Max", Kind::Float) => Binary::Max,
                ("Pow", Kind::Float) => Binary::Pow,
                ("Div", Kind::Float) => Binary::Div,
                ("Equal", Kind::Float) => Binary::Equal,
                ("Greater", Kind::Float) => Binary::Greater,
                ("Less", Kind::Float) => Binary::Less,
                _ => return Err(format!("unsupported operator or operands: {name}")),
            };
            let out = if matches!(op, Binary::Equal | Binary::Greater | Binary::Less) {
                Kind::Bool
            } else {
                k
            };
            emit(ops, Op::Binary(op, i, j), out, r || b.scalar()?.2)
        }
        _ => return Err(format!("unsupported operator or operands: {name}")),
    };
    if !attrs.0.is_empty() {
        return Err(format!("unexpected attributes on {name}"));
    }
    Ok(t)
}
impl Graph {
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > 64 * 1024 * 1024 {
            return Err("oversized ONNX model".into());
        }
        let model = Message::parse(bytes, &[1, 2, 3, 4, 5, 6, 7, 8])?;
        if model.int(1)? != 8 {
            return Err("unsupported ONNX IR version".into());
        }
        let mut imports = BTreeMap::new();
        for b in model.bytes(8)? {
            let m = Message::parse(b, &[1, 2])?;
            if imports.insert(m.string(1)?, m.int(2)?).is_some() {
                return Err("duplicate opset import".into());
            }
        }
        if imports != BTreeMap::from([("", 17), ("ai.onnx.ml", 3)]) {
            return Err("unsupported opset imports".into());
        }
        let graph = Message::parse(model.one(7)?, &[1, 2, 5, 11, 12])?;
        signature(graph.one(11)?, "features", 1, 12)?;
        let outputs = graph.bytes(12)?;
        if outputs.len() != 2 {
            return Err("expected two graph outputs".into());
        }
        let mut signatures = BTreeMap::new();
        for out in outputs {
            let m = Message::parse(out, &[1, 2])?;
            let name = m.string(1)?;
            let kind = match name {
                "scores" => 1,
                "label" => 7,
                _ => return Err("unexpected output".into()),
            };
            signature(out, name, kind, 1)?;
            if signatures.insert(name, kind).is_some() {
                return Err("duplicate graph output".into());
            }
        }
        let mut names = HashMap::from([("features", Tensor::Features)]);
        let mut ops = Vec::new();
        for b in graph.bytes(5)? {
            let m = Message::parse(b, &[1, 2, 4, 7, 8, 9])?;
            let name = m.string(8)?;
            if name.is_empty() || names.insert(name, initializer(&m, &mut ops)?).is_some() {
                return Err("invalid initializer name".into());
            }
        }
        for b in graph.bytes(1)? {
            let n = Message::parse(b, &[1, 2, 3, 4, 5, 7])?;
            let args = n
                .bytes(1)?
                .into_iter()
                .map(|input| {
                    let name = std::str::from_utf8(input).map_err(|_| "invalid input name")?;
                    names
                        .get(name)
                        .ok_or_else(|| format!("undefined node input {name}"))
                })
                .collect::<Result<Vec<_>>>()?;
            let t = compile(&n, &args, &mut ops)?;
            let output = n.string(2)?;
            if output.is_empty() || names.insert(output, t).is_some() {
                return Err("invalid node output name".into());
            }
        }
        let output = |name, kind| match names.get(name) {
            Some(Tensor::Scalar {
                slot,
                kind: k,
                row: true,
            }) if *k == kind => Ok(*slot),
            _ => Err(format!("invalid {name} output")),
        };
        Ok(Self {
            ops,
            score: output("scores", Kind::Float)?,
            label: output("label", Kind::Int)?,
        })
    }
}
