//! Evaluator for single rows of the binary random forest export.
mod tree;
mod wire;
use std::collections::BTreeMap;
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
    fn ints(&mut self, name: &str) -> Result<Vec<i64>> {
        self.take(name, 7, 8)?.ints(8)
    }
    fn floats(&mut self, name: &str) -> Result<Vec<f32>> {
        self.take(name, 6, 7)?.floats(7)
    }
}
pub(crate) struct Graph {
    forest: Vec<Vec<tree::Node>>,
}
impl Graph {
    pub(crate) fn attack_probability(&self, features: &[f32; 12]) -> f32 {
        self.forest
            .iter()
            .map(|nodes| tree::evaluate(nodes, features))
            .sum::<f32>()
    }
}
fn signature(b: &[u8], name: &str, kind: i64, width: i64) -> Result<()> {
    let v = Message::parse(b, &[1, 2])?;
    let ty = Message::parse(v.one(2)?, &[1])?;
    let tensor = Message::parse(ty.one(1)?, &[1, 2])?;
    let shape = Message::parse(tensor.one(2)?, &[1])?;
    let dims = shape.bytes(1)?;
    if v.string(1)? != name
        || tensor.int(1)? != kind
        || dims.len() != if width == 0 { 1 } else { 2 }
        || !dims[0].is_empty()
        || (width != 0 && Message::parse(dims[1], &[1])?.int(1)? != width)
    {
        return Err(format!("invalid signature for {name}"));
    }
    Ok(())
}
impl Graph {
    pub(crate) fn decode(bytes: &[u8], label_name: &str, probability_name: &str) -> Result<Self> {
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
            let version = m.int(2)?;
            if imports
                .insert(m.string(1)?, version)
                .is_some_and(|old| old != version)
            {
                return Err("duplicate opset import".into());
            }
        }
        if imports != BTreeMap::from([("", 17), ("ai.onnx.ml", 1)]) {
            return Err("unsupported opset imports".into());
        }
        let graph = Message::parse(model.one(7)?, &[1, 2, 11, 12])?;
        signature(graph.one(11)?, "features", 1, 12)?;
        let outputs = graph.bytes(12)?;
        let [label, probs] = outputs.as_slice() else {
            return Err("expected two graph outputs".into());
        };
        signature(label, label_name, 7, 0)?;
        signature(probs, probability_name, 1, 2)?;
        let node = Message::parse(graph.one(1)?, &[1, 2, 3, 4, 5, 7])?;
        if node.string(1)? != "features"
            || node.bytes(2)? != [label_name.as_bytes(), probability_name.as_bytes()]
            || node.string(4)? != "TreeEnsembleClassifier"
            || node.string(7)? != "ai.onnx.ml"
        {
            return Err("unsupported classifier node".into());
        }
        let mut attrs = Attributes::parse(&node)?;
        let forest = tree::decode(&mut attrs)?;
        if !attrs.0.is_empty() {
            return Err("unexpected classifier attributes".into());
        }
        Ok(Self { forest })
    }
}
