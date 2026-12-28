// MIT License
//
// Copyright (c) 2026 Context.dev
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

//! Decoder for the four v2 forests packed in cursed.bin.
use std::sync::OnceLock;

pub(super) struct Model {
    pub row: Forest,
    pub col: Forest,
    pub kind: Forest,
    pub orientation: Forest,
}
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn byte(&mut self) -> Option<u8> {
        let (x, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*x)
    }
    fn word(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes([self.byte()?, self.byte()?]))
    }
    fn varint(&mut self) -> Option<i64> {
        let mut n = 0;
        for shift in (0..56).step_by(7) {
            let b = self.byte()?;
            n |= i64::from(b & 127) << shift;
            if b < 128 {
                return Some(n);
            }
        }
        None
    }
}

enum Node {
    Leaf(f64),
    Split { feature: usize, threshold: f64, left: usize, right: usize },
}
pub(super) struct Forest {
    roots: Vec<usize>,
    nodes: Vec<Node>,
    outputs: usize,
}

impl Forest {
    fn read(rd: &mut Reader, dimensions: usize, outputs: usize) -> Option<Self> {
        if rd.byte()? != u8::from(outputs == 1) || usize::from(rd.byte()?) != outputs {
            return None;
        }
        let trees = rd.word()?;
        rd.0 = rd.0.get(8..)?; // sigmoid and v1 scale
        let mut features = Vec::new();
        for _ in 0..rd.byte()? {
            let feature = usize::from(rd.word()?);
            if feature >= dimensions {
                return None;
            }
            features.push((feature, Vec::new()));
        }
        for (_, thresholds) in &mut features {
            let n = rd.varint()?;
            let z = rd.varint()?;
            let mut x = (z >> 1) ^ -(z & 1);
            thresholds.push(x);
            for _ in 1..n {
                x = x.checked_add(rd.varint()?)?;
                thresholds.push(x);
            }
        }
        let width = rd.byte()?;
        let mut forest = Self { roots: Vec::with_capacity(trees.into()), nodes: Vec::new(), outputs };
        for _ in 0..trees {
            let scale = 2_f64.powi(rd.byte()? as i8 as i32);
            let leaf = *rd.0.first()? == 255;
            if leaf {
                rd.byte()?;
            }
            let root = forest.node(rd, &features, width, scale, leaf, 0)?;
            forest.roots.push(root);
        }
        Some(forest)
    }
    fn node(
        &mut self,
        rd: &mut Reader,
        features: &[(usize, Vec<i64>)],
        width: u8,
        scale: f64,
        leaf: bool,
        depth: u8,
    ) -> Option<usize> {
        if depth > 64 {
            return None;
        }
        let node = if leaf {
            Node::Leaf(f64::from(rd.word()? as i16) * scale)
        } else {
            let (feature, thresholds) = features.get(usize::from(rd.byte()?))?;
            let (x, flag) = match width {
                2 => (u16::from(rd.byte()?), 64),
                3 => (rd.word()?, 16384),
                _ => return None,
            };
            Node::Split {
                feature: *feature,
                threshold: *thresholds.get(usize::from(x & (flag - 1)))? as f64,
                left: self.node(rd, features, width, scale, x & (flag * 2) != 0, depth + 1)?,
                right: self.node(rd, features, width, scale, x & flag != 0, depth + 1)?,
            }
        };
        self.nodes.push(node);
        Some(self.nodes.len() - 1)
    }

    // Softmax and a positive sigmoid preserve the ordering of the scores.
    pub fn class<const N: usize>(&self, input: &[f64; N]) -> usize {
        let values = input.map(|x| if x.is_finite() { (x * 10000.0 + 0.5).floor() } else { -10000.0 });
        let mut scores = [0.; 7];
        for (i, &root) in self.roots.iter().enumerate() {
            let mut n = root;
            loop {
                match self.nodes[n] {
                    Node::Leaf(v) => {
                        scores[i % self.outputs] += v;
                        break;
                    }
                    Node::Split { feature, threshold, left, right } => {
                        n = if values[feature] <= threshold { left } else { right }
                    }
                }
            }
        }
        if self.outputs == 1 {
            return usize::from(scores[0] > 0.);
        }
        (1..self.outputs).fold(0, |best, i| if scores[i] > scores[best] { i } else { best })
    }
}
fn decode(bytes: &[u8]) -> Option<Model> {
    // The feature order, classes and inference rules are specific to this artifact.
    if bytes.len() != 39890
        || bytes.iter().fold(2166136261u32, |h, &b| (h ^ u32::from(b)).wrapping_mul(16777619)) != 373066607
    {
        return None;
    }
    let mut rd = Reader(bytes.strip_prefix(b"CTB1")?);
    let n = rd.word()?;
    rd.0 = rd.0.get(usize::from(n)..)?;
    let model = Model {
        row: Forest::read(&mut rd, 130, 7)?,
        col: Forest::read(&mut rd, 42, 3)?,
        kind: Forest::read(&mut rd, 35, 1)?,
        orientation: Forest::read(&mut rd, 35, 1)?,
    };
    rd.0.is_empty().then_some(model)
}
pub(super) fn get() -> Option<&'static Model> {
    static MODEL: OnceLock<Option<Model>> = OnceLock::new();
    MODEL.get_or_init(|| decode(include_bytes!("cursed.bin"))).as_ref()
}

#[test]
fn a_damaged_forest_is_not_used() {
    let mut bad = include_bytes!("cursed.bin").to_vec();
    bad[500] ^= 1;
    assert!(decode(&bad).is_none());
    assert!(decode(&bad[..4]).is_none());
}
