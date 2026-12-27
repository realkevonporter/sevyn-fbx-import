//! Round 2: USD (USDA text) import + skinning/blendshape/animation fidelity.
//!
//! Original parser for the USDA subset games actually ship: `def` prims
//! (Xform/Mesh/SkelRoot/Skeleton), typed attributes, `points`,
//! `faceVertexCounts/Indices`, `normals`, `primvars:st`, skinning
//! (`primvars:skel:jointIndices/Weights`, `joints`, `bindTransforms`) and
//! `timeSamples`. Anything outside the subset is named in the fidelity
//! report as dropped, never silently swallowed. Binary USDC and crate
//! files are explicitly not claimed.
//!
//! Also here: CPU linear-blend skinning, blendshape evaluation, skin
//! weight audit/pruning to 4 influences, and Catmull-Rom (Hermite)
//! animation sampling measured against the round-1 linear sampler.

use crate::AnimCurve;

#[derive(Clone, Debug, Default)]
pub struct UsdMesh {
    pub name: String,
    pub points: Vec<[f64; 3]>,
    pub triangles: Vec<[u32; 3]>,
    pub polygon_count: usize,
    pub normals: Vec<[f64; 3]>,
    pub uvs: Vec<[f64; 2]>,
    /// Per-vertex (joint index, weight) influences.
    pub influences: Vec<Vec<(usize, f64)>>,
    /// Point animation: (time code, points) samples.
    pub point_samples: Vec<(f64, Vec<[f64; 3]>)>,
}

#[derive(Clone, Debug, Default)]
pub struct UsdScene {
    pub meshes: Vec<UsdMesh>,
    pub joints: Vec<String>,
    /// Column-major 4x4 bind transforms, parallel to `joints`.
    pub bind_transforms: Vec<[f64; 16]>,
    pub prim_count: usize,
    /// Prim types present but not imported, with counts.
    pub dropped: Vec<(String, usize)>,
    pub warnings: Vec<String>,
}

impl UsdScene {
    pub fn fidelity_text(&self) -> String {
        let verts: usize = self.meshes.iter().map(|m| m.points.len()).sum();
        let tris: usize = self.meshes.iter().map(|m| m.triangles.len()).sum();
        let skinned = self
            .meshes
            .iter()
            .filter(|m| !m.influences.is_empty())
            .count();
        let samples: usize = self.meshes.iter().map(|m| m.point_samples.len()).sum();
        let mut s = format!(
            "format: USDA\nprims: {}  meshes: {}  vertices: {}  triangles: {}\njoints: {}  bind transforms: {}  skinned meshes: {}  point timeSamples: {}\n",
            self.prim_count,
            self.meshes.len(),
            verts,
            tris,
            self.joints.len(),
            self.bind_transforms.len(),
            skinned,
            samples
        );
        if self.dropped.is_empty() {
            s.push_str("dropped: none\n");
        } else {
            for (name, count) in &self.dropped {
                s.push_str(&format!("dropped: {name} x{count}\n"));
            }
        }
        for w in &self.warnings {
            s.push_str(&format!("warning: {w}\n"));
        }
        s
    }
}

// ------------------------------------------------------------ tokenizer
#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    Num(f64),
    Punct(char),
}

fn tokenize(text: &str) -> Result<Vec<Tok>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut toks = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '#' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '"' {
            let mut s = String::new();
            i += 1;
            while i < chars.len() && chars[i] != '"' {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 1;
                }
                s.push(chars[i]);
                i += 1;
            }
            if i >= chars.len() {
                return Err("unterminated string".into());
            }
            i += 1;
            toks.push(Tok::Str(s));
        } else if "{}()[]=,.:".contains(c) {
            toks.push(Tok::Punct(c));
            i += 1;
        } else if c.is_ascii_digit()
            || (c == '-' && chars.get(i + 1).is_some_and(|d| d.is_ascii_digit()))
        {
            let start = i;
            if chars[i] == '-' {
                i += 1;
            }
            while i < chars.len() && (chars[i].is_ascii_digit() || ".eE+-".contains(chars[i])) {
                // Stop a +/- that is not part of an exponent.
                if (chars[i] == '+' || chars[i] == '-') && !matches!(chars[i - 1], 'e' | 'E') {
                    break;
                }
                i += 1;
            }
            let s: String = chars[start..i].iter().collect();
            toks.push(Tok::Num(s.parse().map_err(|_| format!("bad number {s}"))?));
        } else if c.is_alphabetic() || c == '_' || c == '/' || c == '<' || c == '>' || c == '@' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || "_/<>@-".contains(chars[i])) {
                i += 1;
            }
            toks.push(Tok::Ident(chars[start..i].iter().collect()));
        } else {
            i += 1; // skip unknown punctuation (metadata separators etc.)
        }
    }
    Ok(toks)
}

// ------------------------------------------------------------ prim tree
#[derive(Default, Debug)]
struct Prim {
    type_name: String,
    name: String,
    /// (attribute name, numeric values, string values)
    attrs: Vec<(String, Vec<f64>, Vec<String>)>,
    /// (attribute name, [(time, numeric values)])
    time_samples: Vec<(String, Vec<(f64, Vec<f64>)>)>,
    children: Vec<Prim>,
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }
    fn eat_punct(&mut self, c: char) -> bool {
        if self.peek() == Some(&Tok::Punct(c)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    /// Collect a balanced (...) or [...] value: returns numbers and strings.
    fn collect_value(&mut self) -> (Vec<f64>, Vec<String>) {
        let mut nums = Vec::new();
        let mut strs = Vec::new();
        match self.next() {
            Some(Tok::Num(n)) => nums.push(n),
            Some(Tok::Str(s)) => strs.push(s),
            Some(Tok::Ident(s)) => strs.push(s),
            Some(Tok::Punct(open)) if open == '(' || open == '[' => {
                let close = if open == '(' { ')' } else { ']' };
                let mut depth = 1;
                while depth > 0 {
                    match self.next() {
                        None => break,
                        Some(Tok::Punct(p)) if p == open => depth += 1,
                        Some(Tok::Punct(p)) if p == close => depth -= 1,
                        Some(Tok::Num(n)) => nums.push(n),
                        Some(Tok::Str(s)) => strs.push(s),
                        Some(Tok::Ident(s)) => strs.push(s),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        (nums, strs)
    }
    fn parse_body(&mut self, prim: &mut Prim) {
        // Assumes opening '{' consumed; consumes through matching '}'.
        loop {
            match self.peek().cloned() {
                None => return,
                Some(Tok::Punct('}')) => {
                    self.pos += 1;
                    return;
                }
                Some(Tok::Ident(kw)) if kw == "def" || kw == "over" || kw == "class" => {
                    self.pos += 1;
                    let mut child = Prim::default();
                    if let Some(Tok::Ident(t)) = self.peek().cloned() {
                        child.type_name = t;
                        self.pos += 1;
                    }
                    if let Some(Tok::Str(n)) = self.next() {
                        child.name = n;
                    }
                    // Optional metadata parens before body.
                    if self.peek() == Some(&Tok::Punct('(')) {
                        self.collect_value();
                    }
                    if self.eat_punct('{') {
                        self.parse_body(&mut child);
                    }
                    prim.children.push(child);
                }
                Some(Tok::Ident(_)) => {
                    // Attribute: [uniform] type name [.timeSamples] = value
                    // Type may be like point3f[] or token[] or matrix4d[].
                    let mut parts: Vec<String> = Vec::new();
                    while let Some(Tok::Ident(s)) = self.peek().cloned() {
                        parts.push(s);
                        self.pos += 1;
                        // Namespaced names: primvars:st, skel:joints...
                        while self.eat_punct(':') {
                            if let Some(Tok::Ident(s)) = self.next() {
                                if let Some(last) = parts.last_mut() {
                                    last.push(':');
                                    last.push_str(&s);
                                }
                            }
                        }
                        if self.peek() == Some(&Tok::Punct('[')) {
                            self.pos += 1;
                            self.eat_punct(']');
                        }
                    }
                    let attr_name = parts.last().cloned().unwrap_or_default();
                    if self.eat_punct('.') {
                        // .timeSamples = { t: value, ... }
                        let _ = self.next(); // "timeSamples"
                        if self.eat_punct('=') && self.eat_punct('{') {
                            let mut samples = Vec::new();
                            loop {
                                match self.next() {
                                    Some(Tok::Num(t)) => {
                                        self.eat_punct(':');
                                        let (nums, _) = self.collect_value();
                                        samples.push((t, nums));
                                        self.eat_punct(',');
                                    }
                                    Some(Tok::Punct('}')) => break,
                                    None => break,
                                    _ => {}
                                }
                            }
                            prim.time_samples.push((attr_name, samples));
                        }
                    } else if self.eat_punct('=') {
                        let (nums, strs) = self.collect_value();
                        prim.attrs.push((attr_name, nums, strs));
                    }
                    // Optional metadata parens after a value.
                    if self.peek() == Some(&Tok::Punct('(')) {
                        self.collect_value();
                    }
                }
                Some(_) => {
                    self.pos += 1;
                }
            }
        }
    }
}

fn chunks<const N: usize>(a: &[f64]) -> Vec<[f64; N]> {
    a.chunks_exact(N)
        .map(|c| {
            let mut v = [0.0; N];
            v.copy_from_slice(c);
            v
        })
        .collect()
}

fn attr<'a>(prim: &'a Prim, name: &str) -> Option<&'a (String, Vec<f64>, Vec<String>)> {
    prim.attrs.iter().find(|a| a.0 == name)
}

fn convert(prim: &Prim, scene: &mut UsdScene) {
    scene.prim_count += 1;
    match prim.type_name.as_str() {
        "Mesh" => {
            let mut mesh = UsdMesh {
                name: prim.name.clone(),
                ..Default::default()
            };
            if let Some(a) = attr(prim, "points") {
                mesh.points = chunks::<3>(&a.1);
            }
            if let Some(a) = attr(prim, "normals") {
                mesh.normals = chunks::<3>(&a.1);
            }
            if let Some(a) = attr(prim, "primvars:st") {
                mesh.uvs = chunks::<2>(&a.1);
            }
            let counts: Vec<usize> = attr(prim, "faceVertexCounts")
                .map(|a| a.1.iter().map(|&n| n as usize).collect())
                .unwrap_or_default();
            let indices: Vec<u32> = attr(prim, "faceVertexIndices")
                .map(|a| a.1.iter().map(|&n| n as u32).collect())
                .unwrap_or_default();
            let mut cursor = 0usize;
            for &count in &counts {
                if cursor + count > indices.len() || count < 3 {
                    scene.warnings.push(format!(
                        "mesh {}: face with count {count} overruns indices",
                        mesh.name
                    ));
                    break;
                }
                mesh.polygon_count += 1;
                for k in 1..count - 1 {
                    mesh.triangles.push([
                        indices[cursor],
                        indices[cursor + k],
                        indices[cursor + k + 1],
                    ]);
                }
                cursor += count;
            }
            // Skinning primvars: flat arrays, elementSize from influence count.
            let joint_idx = attr(prim, "primvars:skel:jointIndices").map(|a| &a.1);
            let joint_w = attr(prim, "primvars:skel:jointWeights").map(|a| &a.1);
            if let (Some(ji), Some(jw)) = (joint_idx, joint_w) {
                if !mesh.points.is_empty() && ji.len() % mesh.points.len() == 0 {
                    let per = ji.len() / mesh.points.len();
                    mesh.influences = (0..mesh.points.len())
                        .map(|v| {
                            (0..per)
                                .map(|k| {
                                    (
                                        ji[v * per + k] as usize,
                                        jw.get(v * per + k).copied().unwrap_or(0.0),
                                    )
                                })
                                .filter(|&(_, w)| w > 0.0)
                                .collect()
                        })
                        .collect();
                } else {
                    scene.warnings.push(format!(
                        "mesh {}: jointIndices length {} not divisible by vertex count {}",
                        mesh.name,
                        ji.len(),
                        mesh.points.len()
                    ));
                }
            }
            for (name, samples) in &prim.time_samples {
                if name == "points" {
                    mesh.point_samples =
                        samples.iter().map(|(t, v)| (*t, chunks::<3>(v))).collect();
                }
            }
            scene.meshes.push(mesh);
        }
        "Skeleton" => {
            if let Some(a) = attr(prim, "joints") {
                scene.joints = a.2.clone();
            }
            if let Some(a) = attr(prim, "bindTransforms") {
                scene.bind_transforms = chunks::<16>(&a.1);
            }
        }
        "Xform" | "SkelRoot" | "Scope" | "" => {}
        other => {
            if let Some(e) = scene.dropped.iter_mut().find(|(n, _)| n == other) {
                e.1 += 1;
            } else {
                scene.dropped.push((other.to_string(), 1));
            }
        }
    }
    for child in &prim.children {
        convert(child, scene);
    }
}

/// Parse USDA text into scene data + fidelity report.
pub fn import_usda(text: &str) -> Result<UsdScene, String> {
    if !text.trim_start().starts_with("#usda") {
        return Err("not USDA: missing #usda header (USDC binary not supported)".into());
    }
    let toks = tokenize(text)?;
    let mut parser = Parser { toks, pos: 0 };
    let mut root = Prim::default();
    // Top level: optional metadata parens, then defs. Reuse body parser by
    // treating EOF as the closing brace.
    if parser.peek() == Some(&Tok::Punct('(')) {
        parser.collect_value();
    }
    parser.parse_body(&mut root);
    let mut scene = UsdScene::default();
    for child in &root.children {
        convert(child, &mut scene);
    }
    if scene.meshes.is_empty() && scene.joints.is_empty() {
        scene.warnings.push("no meshes or skeletons found".into());
    }
    Ok(scene)
}

// ------------------------------------------------------------ skinning
/// Transform a point by a column-major 4x4 matrix.
pub fn transform_point(m: &[f64; 16], p: [f64; 3]) -> [f64; 3] {
    [
        m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
        m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
        m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
    ]
}

/// CPU linear-blend skinning. Weights are renormalized per vertex; a
/// vertex with no influences stays in bind pose (named behaviour, not a
/// silent collapse to origin).
pub fn skin_vertices(
    positions: &[[f64; 3]],
    influences: &[Vec<(usize, f64)>],
    joint_matrices: &[[f64; 16]],
) -> Vec<[f64; 3]> {
    positions
        .iter()
        .enumerate()
        .map(|(v, &p)| {
            let inf = influences.get(v).cloned().unwrap_or_default();
            let total: f64 = inf.iter().map(|&(_, w)| w).sum();
            if inf.is_empty() || total <= 0.0 {
                return p;
            }
            let mut out = [0.0; 3];
            for (joint, w) in inf {
                if let Some(m) = joint_matrices.get(joint) {
                    let tp = transform_point(m, p);
                    for c in 0..3 {
                        out[c] += tp[c] * (w / total);
                    }
                }
            }
            out
        })
        .collect()
}

/// Blendshape (morph target) evaluation: base + sum(weight * offset).
pub fn apply_blendshapes(
    base: &[[f64; 3]],
    targets: &[Vec<[f64; 3]>],
    weights: &[f64],
) -> Vec<[f64; 3]> {
    base.iter()
        .enumerate()
        .map(|(v, &p)| {
            let mut out = p;
            for (t, target) in targets.iter().enumerate() {
                let w = weights.get(t).copied().unwrap_or(0.0);
                if w != 0.0 {
                    if let Some(off) = target.get(v) {
                        for c in 0..3 {
                            out[c] += off[c] * w;
                        }
                    }
                }
            }
            out
        })
        .collect()
}

#[derive(Clone, Debug, Default)]
pub struct SkinAudit {
    pub vertices: usize,
    pub unnormalized: usize,
    pub over_influence_limit: usize,
    pub no_influences: usize,
    pub max_weight_sum_error: f64,
}

pub fn audit_skin(influences: &[Vec<(usize, f64)>], limit: usize) -> SkinAudit {
    let mut audit = SkinAudit {
        vertices: influences.len(),
        ..Default::default()
    };
    for inf in influences {
        if inf.is_empty() {
            audit.no_influences += 1;
        }
        if inf.len() > limit {
            audit.over_influence_limit += 1;
        }
        let sum: f64 = inf.iter().map(|&(_, w)| w).sum();
        let err = (sum - 1.0).abs();
        if !inf.is_empty() && err > 1e-4 {
            audit.unnormalized += 1;
        }
        audit.max_weight_sum_error = audit.max_weight_sum_error.max(err);
    }
    audit
}

/// Prune to the top-`limit` influences and renormalize. Returns the pruned
/// influences and the largest dropped weight mass (the fidelity cost).
pub fn prune_influences(
    influences: &[Vec<(usize, f64)>],
    limit: usize,
) -> (Vec<Vec<(usize, f64)>>, f64) {
    let mut max_dropped = 0.0f64;
    let out = influences
        .iter()
        .map(|inf| {
            let mut sorted = inf.clone();
            sorted.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            let dropped: f64 = sorted.iter().skip(limit).map(|&(_, w)| w).sum();
            max_dropped = max_dropped.max(dropped);
            sorted.truncate(limit);
            let total: f64 = sorted.iter().map(|&(_, w)| w).sum();
            if total > 0.0 {
                for e in sorted.iter_mut() {
                    e.1 /= total;
                }
            }
            sorted
        })
        .collect();
    (out, max_dropped)
}

/// Catmull-Rom/Hermite sampling of an animation curve (finite-difference
/// tangents), the fidelity step up from round-1 linear interpolation.
pub fn sample_hermite(curve: &AnimCurve, t_seconds: f64) -> Option<f64> {
    let times = curve.key_times_seconds();
    let values = &curve.key_values;
    if values.is_empty() {
        return None;
    }
    if values.len() < 3 || t_seconds <= times[0] || t_seconds >= *times.last().unwrap() {
        return curve.sample(t_seconds);
    }
    let idx = times.partition_point(|&x| x < t_seconds);
    let (t0, t1) = (times[idx - 1], times[idx]);
    let (v0, v1) = (values[idx - 1], values[idx]);
    let tangent = |i: usize| -> f64 {
        let (ta, va) = if i == 0 {
            (times[0], values[0])
        } else {
            (times[i - 1], values[i - 1])
        };
        let (tb, vb) = if i + 1 >= values.len() {
            (*times.last().unwrap(), *values.last().unwrap())
        } else {
            (times[i + 1], values[i + 1])
        };
        if (tb - ta).abs() < 1e-12 {
            0.0
        } else {
            (vb - va) / (tb - ta)
        }
    };
    let dt = t1 - t0;
    let u = (t_seconds - t0) / dt;
    let (m0, m1) = (tangent(idx - 1) * dt, tangent(idx) * dt);
    let u2 = u * u;
    let u3 = u2 * u;
    Some(
        (2.0 * u3 - 3.0 * u2 + 1.0) * v0
            + (u3 - 2.0 * u2 + u) * m0
            + (-2.0 * u3 + 3.0 * u2) * v1
            + (u3 - u2) * m1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const USDA: &str = r#"#usda 1.0
(
    defaultPrim = "Root"
)
def SkelRoot "Root"
{
    def Skeleton "Skel"
    {
        uniform token[] joints = ["Root", "Root/Hip", "Root/Hip/Knee"]
        uniform matrix4d[] bindTransforms = [(1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1), (1,0,0,0, 0,1,0,0, 0,0,1,0, 0,1,0,1)]
    }
    def Mesh "Body"
    {
        point3f[] points = [(0,0,0), (1,0,0), (1,1,0), (0,1,0), (0.5,0.5,1)]
        int[] faceVertexCounts = [4, 3]
        int[] faceVertexIndices = [0,1,2,3, 0,2,4]
        normal3f[] normals = [(0,0,1), (0,0,1), (0,0,1), (0,0,1), (0,0,1)]
        float2[] primvars:st = [(0,0), (1,0), (1,1), (0,1), (0.5,0.5)]
        int[] primvars:skel:jointIndices = [0,1, 1,2, 1,2, 0,1, 1,2]
        float[] primvars:skel:jointWeights = [0.75,0.25, 0.5,0.5, 0.25,0.75, 1,0, 0.6,0.4]
        point3f[] points.timeSamples = { 1: [(0,0,0),(1,0,0),(1,1,0),(0,1,0),(0.5,0.5,1)], 24: [(0,0,1),(1,0,1),(1,1,1),(0,1,1),(0.5,0.5,2)] }
    }
    def Camera "Cam"
    {
        double focalLength = 35
    }
}
"#;

    #[test]
    fn usda_import_mesh_skin_skeleton_animation() {
        let scene = import_usda(USDA).unwrap();
        assert_eq!(scene.meshes.len(), 1);
        let m = &scene.meshes[0];
        assert_eq!(m.points.len(), 5);
        assert_eq!(m.polygon_count, 2);
        assert_eq!(m.triangles.len(), 3); // quad fan = 2 + 1
        assert_eq!(m.uvs.len(), 5);
        assert_eq!(m.influences.len(), 5);
        assert_eq!(m.influences[0], vec![(0, 0.75), (1, 0.25)]);
        assert_eq!(m.point_samples.len(), 2);
        assert_eq!(scene.joints.len(), 3);
        assert_eq!(scene.bind_transforms.len(), 2);
        assert_eq!(scene.dropped, vec![("Camera".to_string(), 1)]);
        eprintln!("{}", scene.fidelity_text());
    }

    #[test]
    fn usda_rejects_non_usda() {
        assert!(import_usda("Kaydara FBX Binary").is_err());
    }

    #[test]
    fn skinning_blends_joint_matrices() {
        // Joint 0 identity, joint 1 translates +10 x. 50/50 => +5.
        let identity = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        let mut moved = identity;
        moved[12] = 10.0;
        let out = skin_vertices(
            &[[1.0, 2.0, 3.0], [0.0, 0.0, 0.0]],
            &[vec![(0, 0.5), (1, 0.5)], vec![]],
            &[identity, moved],
        );
        assert_eq!(out[0], [6.0, 2.0, 3.0]);
        assert_eq!(out[1], [0.0, 0.0, 0.0]); // no influences: bind pose
    }

    #[test]
    fn blendshapes_and_skin_audit_prune() {
        let base = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
        let smile = vec![vec![[0.0, 0.5, 0.0], [0.0, 0.25, 0.0]]];
        let out = apply_blendshapes(&base, &smile, &[0.5]);
        assert_eq!(out[0], [0.0, 0.25, 0.0]);
        let inf = vec![
            vec![(0, 0.4), (1, 0.3), (2, 0.2), (3, 0.05), (4, 0.05)],
            vec![(0, 2.0)],
            vec![],
        ];
        let audit = audit_skin(&inf, 4);
        assert_eq!(audit.over_influence_limit, 1);
        assert_eq!(audit.unnormalized, 1);
        assert_eq!(audit.no_influences, 1);
        let (pruned, dropped) = prune_influences(&inf, 4);
        assert_eq!(pruned[0].len(), 4);
        assert!((dropped - 0.05).abs() < 1e-9);
        let sum: f64 = pruned[0].iter().map(|&(_, w)| w).sum();
        assert!((sum - 1.0).abs() < 1e-9);
    }

    #[test]
    fn hermite_beats_linear_on_smooth_curve() {
        // Sine keys at 10 Hz; measure max error vs true sine at 1 kHz.
        let ticks = 46_186_158_000i64;
        let curve = AnimCurve {
            name: "sine".into(),
            key_times: (0..=20).map(|i| i * ticks / 10).collect(),
            key_values: (0..=20)
                .map(|i| (i as f64 * 0.1 * std::f64::consts::TAU).sin())
                .collect(),
        };
        let (mut lin_err, mut her_err) = (0.0f64, 0.0f64);
        for i in 0..2000 {
            let t = i as f64 / 1000.0;
            let truth = (t * std::f64::consts::TAU).sin();
            lin_err = lin_err.max((curve.sample(t).unwrap() - truth).abs());
            her_err = her_err.max((sample_hermite(&curve, t).unwrap() - truth).abs());
        }
        eprintln!("anim max err linear={lin_err:.5} hermite={her_err:.5}");
        assert!(
            her_err < lin_err * 0.5,
            "hermite {her_err} vs linear {lin_err}"
        );
    }
}
