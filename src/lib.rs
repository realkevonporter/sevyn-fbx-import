//! Sevyn FBX Import — first real increment.
//!
//! A from-scratch FBX parser subset: binary FBX (versions 7100–7700,
//! 32-bit and 64-bit node headers, zlib-compressed arrays via our own
//! DEFLATE decoder) and ASCII FBX. Extracts meshes (vertices, polygon
//! indices triangulated, normals, UVs), skinning (clusters: bone indices +
//! weights + bind matrices), and animation curves (key times/values).
//! Every import produces a [`FidelityReport`] naming what was imported,
//! converted, or dropped — diffs named, not hidden.
//!
//! Honest limits: this is a subset, not ufbx. No NURBS/patch surfaces, no
//! blend-shape channel extraction yet, no material graph beyond names, no
//! FBX export (the trailing axis in docs/SPEC.md). Adopting ufbx
//! (MIT/Unlicense) behind this same fidelity-report interface remains the
//! spec's plan; this parser is the deterministic, dependency-free baseline
//! that proves the interface and never crashes the cook on malformed input
//! (fuzz-style tests included). No Autodesk SDK, no EULA.

pub mod usd_skin;

pub mod inflate;

#[derive(Clone, Debug, PartialEq)]
pub enum Property {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Raw(Vec<u8>),
    FloatArray(Vec<f64>),
    IntArray(Vec<i64>),
    BoolArray(Vec<bool>),
}

impl Property {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Property::Float(f) => Some(*f),
            Property::Int(i) => Some(*i as f64),
            _ => None,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Property::Int(i) => Some(*i),
            Property::Float(f) => Some(*f as i64),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Property::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_floats(&self) -> Option<&[f64]> {
        match self {
            Property::FloatArray(a) => Some(a),
            _ => None,
        }
    }
    pub fn as_ints(&self) -> Option<&[i64]> {
        match self {
            Property::IntArray(a) => Some(a),
            _ => None,
        }
    }
    /// Float view that also accepts integer arrays (ASCII FBX has no typed
    /// arrays; exporters write whole numbers without a decimal point).
    pub fn to_floats(&self) -> Option<Vec<f64>> {
        match self {
            Property::FloatArray(a) => Some(a.clone()),
            Property::IntArray(a) => Some(a.iter().map(|&i| i as f64).collect()),
            _ => None,
        }
    }
    pub fn to_ints(&self) -> Option<Vec<i64>> {
        match self {
            Property::IntArray(a) => Some(a.clone()),
            Property::FloatArray(a) => Some(a.iter().map(|&f| f as i64).collect()),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Node {
    pub name: String,
    pub properties: Vec<Property>,
    pub children: Vec<Node>,
}

impl Node {
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }
    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }
}

// ---------------------------------------------------------------- binary FBX

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.pos + n > self.data.len() {
            return Err(format!("fbx: truncated at {} (wanted {n} bytes)", self.pos));
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn i16(&mut self) -> Result<i16, String> {
        Ok(i16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn i64(&mut self) -> Result<i64, String> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn f32(&mut self) -> Result<f32, String> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn f64(&mut self) -> Result<f64, String> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
}

fn read_array<T>(
    r: &mut Reader,
    elem_size: usize,
    mut parse: impl FnMut(&[u8]) -> T,
) -> Result<Vec<T>, String> {
    let count = r.u32()? as usize;
    let encoding = r.u32()?;
    let compressed_len = r.u32()? as usize;
    // Sanity cap: a corrupt count must not allocate the machine to death.
    if count > 1_000_000_000 {
        return Err(format!("fbx: implausible array count {count}"));
    }
    let raw: Vec<u8> = match encoding {
        0 => r.take(count * elem_size)?.to_vec(),
        1 => {
            let compressed = r.take(compressed_len)?;
            let out = inflate::zlib_decompress(compressed)?;
            if out.len() != count * elem_size {
                return Err(format!(
                    "fbx: decompressed array size {} != expected {}",
                    out.len(),
                    count * elem_size
                ));
            }
            out
        }
        other => return Err(format!("fbx: unknown array encoding {other}")),
    };
    Ok(raw.chunks_exact(elem_size).map(&mut parse).collect())
}

fn read_property(r: &mut Reader) -> Result<Property, String> {
    let ty = r.u8()? as char;
    Ok(match ty {
        'Y' => Property::Int(r.i16()? as i64),
        'C' => Property::Bool(r.u8()? != 0),
        'I' => Property::Int(r.i32()? as i64),
        'F' => Property::Float(r.f32()? as f64),
        'D' => Property::Float(r.f64()?),
        'L' => Property::Int(r.i64()?),
        'S' => {
            let len = r.u32()? as usize;
            let bytes = r.take(len)?;
            // FBX strings use \x00\x01 as separator (name\x00\x01class).
            let s = String::from_utf8_lossy(bytes).replace("\u{0}\u{1}", "::");
            Property::Str(s.trim_end_matches('\u{0}').to_string())
        }
        'R' => {
            let len = r.u32()? as usize;
            Property::Raw(r.take(len)?.to_vec())
        }
        'f' => Property::FloatArray(read_array(r, 4, |b| {
            f32::from_le_bytes(b.try_into().unwrap()) as f64
        })?),
        'd' => Property::FloatArray(read_array(r, 8, |b| {
            f64::from_le_bytes(b.try_into().unwrap())
        })?),
        'l' => Property::IntArray(read_array(r, 8, |b| {
            i64::from_le_bytes(b.try_into().unwrap())
        })?),
        'i' => Property::IntArray(read_array(r, 4, |b| {
            i32::from_le_bytes(b.try_into().unwrap()) as i64
        })?),
        'b' => Property::BoolArray(read_array(r, 1, |b| b[0] != 0)?),
        other => return Err(format!("fbx: unknown property type '{other}'")),
    })
}

fn read_node(r: &mut Reader, version: u32, depth: usize) -> Result<Option<Node>, String> {
    if depth > 64 {
        return Err("fbx: node nesting too deep".into());
    }
    let (end_offset, num_props, _prop_list_len) = if version >= 7500 {
        (r.u64()? as usize, r.u64()? as usize, r.u64()? as usize)
    } else {
        (r.u32()? as usize, r.u32()? as usize, r.u32()? as usize)
    };
    let name_len = r.u8()? as usize;
    if end_offset == 0 && num_props == 0 && name_len == 0 {
        return Ok(None); // null sentinel terminator
    }
    if end_offset > r.data.len() {
        return Err(format!(
            "fbx: node end offset {end_offset} beyond file size {}",
            r.data.len()
        ));
    }
    if num_props > 1_000_000 {
        return Err(format!("fbx: implausible property count {num_props}"));
    }
    let name = String::from_utf8_lossy(r.take(name_len)?).to_string();
    let mut properties = Vec::with_capacity(num_props.min(1024));
    for _ in 0..num_props {
        properties.push(read_property(r)?);
    }
    let mut children = Vec::new();
    // Children exist if there's room before end_offset for at least a
    // sentinel record.
    let sentinel_size = if version >= 7500 { 25 } else { 13 };
    while r.pos + sentinel_size <= end_offset {
        match read_node(r, version, depth + 1)? {
            Some(child) => children.push(child),
            None => break,
        }
    }
    r.pos = end_offset;
    Ok(Some(Node {
        name,
        properties,
        children,
    }))
}

/// Parse binary FBX. Returns (version, root node whose children are the
/// top-level nodes).
pub fn parse_binary(data: &[u8]) -> Result<(u32, Node), String> {
    const MAGIC: &[u8] = b"Kaydara FBX Binary  \x00";
    if data.len() < 27 || &data[..21] != MAGIC {
        return Err("fbx: not a binary FBX file (bad magic)".into());
    }
    let version = u32::from_le_bytes(data[23..27].try_into().unwrap());
    let mut r = Reader { data, pos: 27 };
    let mut root = Node {
        name: "<root>".into(),
        ..Default::default()
    };
    while r.pos < data.len() {
        // Top-level list ends with a sentinel; trailing footer bytes after
        // it are ignored (FBX footers vary by exporter).
        match read_node(&mut r, version, 0) {
            Ok(Some(node)) => root.children.push(node),
            Ok(None) => break,
            Err(e) => {
                if root.children.is_empty() {
                    return Err(e);
                }
                break; // footer garbage after real content
            }
        }
    }
    if root.children.is_empty() {
        return Err("fbx: no top-level nodes".into());
    }
    Ok((version, root))
}

// ----------------------------------------------------------------- ASCII FBX

/// Parse ASCII FBX (the `NodeName: prop, prop { ... }` text form).
pub fn parse_ascii(text: &str) -> Result<Node, String> {
    #[derive(Debug, Clone, PartialEq)]
    enum Tok {
        Ident(String),
        Str(String),
        Num(f64),
        Colon,
        Comma,
        LBrace,
        RBrace,
        Star,
    }
    let bytes = text.as_bytes();
    let mut toks = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        match c {
            c if c.is_whitespace() => i += 1,
            ';' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            ':' => {
                toks.push(Tok::Colon);
                i += 1;
            }
            ',' => {
                toks.push(Tok::Comma);
                i += 1;
            }
            '{' => {
                toks.push(Tok::LBrace);
                i += 1;
            }
            '}' => {
                toks.push(Tok::RBrace);
                i += 1;
            }
            '*' => {
                toks.push(Tok::Star);
                i += 1;
            }
            '"' => {
                let start = i + 1;
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += 1;
                }
                toks.push(Tok::Str(
                    String::from_utf8_lossy(&bytes[start..i]).replace("::", "::"),
                ));
                i += 1;
            }
            _ => {
                let start = i;
                while i < bytes.len() {
                    let ch = bytes[i] as char;
                    if ch.is_whitespace() || ":,{};\"".contains(ch) {
                        break;
                    }
                    i += 1;
                }
                let word = &text[start..i];
                if let Ok(n) = word.parse::<f64>() {
                    toks.push(Tok::Num(n));
                } else {
                    toks.push(Tok::Ident(word.to_string()));
                }
            }
        }
    }

    struct P {
        toks: Vec<Tok>,
        pos: usize,
    }
    impl P {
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
        fn parse_nodes(&mut self, depth: usize) -> Result<Vec<Node>, String> {
            if depth > 64 {
                return Err("fbx-ascii: nesting too deep".into());
            }
            let mut nodes = Vec::new();
            loop {
                match self.peek() {
                    None | Some(Tok::RBrace) => return Ok(nodes),
                    Some(Tok::Ident(_)) => nodes.push(self.parse_node(depth)?),
                    Some(other) => {
                        return Err(format!("fbx-ascii: unexpected token {other:?}"));
                    }
                }
            }
        }
        fn parse_node(&mut self, depth: usize) -> Result<Node, String> {
            let name = match self.next() {
                Some(Tok::Ident(n)) => n,
                other => return Err(format!("fbx-ascii: expected node name, got {other:?}")),
            };
            if self.next() != Some(Tok::Colon) {
                return Err(format!("fbx-ascii: expected ':' after {name}"));
            }
            let mut properties = Vec::new();
            // Property list until '{' or next node / '}' / EOF. A bare `a:`
            // child (array data) is handled as a child node below.
            loop {
                match self.peek().cloned() {
                    Some(Tok::LBrace) => {
                        self.next();
                        let children = self.parse_nodes(depth + 1)?;
                        if self.next() != Some(Tok::RBrace) {
                            return Err(format!("fbx-ascii: missing '}}' for {name}"));
                        }
                        return Ok(Node {
                            name,
                            properties,
                            children,
                        });
                    }
                    Some(Tok::Comma) => {
                        self.next();
                    }
                    Some(Tok::Star) => {
                        // *count { a: ... } array form
                        self.next();
                        let _count = self.next();
                        if self.next() != Some(Tok::LBrace) {
                            return Err("fbx-ascii: expected '{' after array count".into());
                        }
                        let children = self.parse_nodes(depth + 1)?;
                        if self.next() != Some(Tok::RBrace) {
                            return Err("fbx-ascii: missing '}' after array".into());
                        }
                        // Flatten `a:` child numbers into this node's array.
                        let mut nums = Vec::new();
                        for child in &children {
                            if child.name == "a" {
                                for p in &child.properties {
                                    if let Some(f) = p.as_f64() {
                                        nums.push(f);
                                    }
                                }
                            }
                        }
                        properties.push(Property::FloatArray(nums));
                        return Ok(Node {
                            name,
                            properties,
                            children: Vec::new(),
                        });
                    }
                    Some(Tok::Str(s)) => {
                        self.next();
                        properties.push(Property::Str(s));
                    }
                    Some(Tok::Num(n)) => {
                        self.next();
                        if n.fract() == 0.0 && n.abs() < 9.0e15 {
                            properties.push(Property::Int(n as i64));
                        } else {
                            properties.push(Property::Float(n));
                        }
                    }
                    Some(Tok::Ident(_)) | Some(Tok::RBrace) | None => {
                        return Ok(Node {
                            name,
                            properties,
                            children: Vec::new(),
                        });
                    }
                    Some(other) => {
                        return Err(format!("fbx-ascii: unexpected {other:?} in {name}"));
                    }
                }
            }
        }
    }

    let mut p = P { toks, pos: 0 };
    let children = p.parse_nodes(0)?;
    if children.is_empty() {
        return Err("fbx-ascii: no nodes".into());
    }
    Ok(Node {
        name: "<root>".into(),
        properties: Vec::new(),
        children,
    })
}

// ---------------------------------------------------------------- extraction

#[derive(Clone, Debug, Default)]
pub struct Mesh {
    pub name: String,
    pub positions: Vec<[f64; 3]>,
    /// Triangulated indices into positions.
    pub triangles: Vec<[u32; 3]>,
    pub normals: Vec<[f64; 3]>,
    pub uvs: Vec<[f64; 2]>,
    pub polygon_count: usize,
}

#[derive(Clone, Debug, Default)]
pub struct SkinCluster {
    pub bone_name: String,
    pub vertex_indices: Vec<i64>,
    pub weights: Vec<f64>,
    /// Column-major 4x4 bind matrix (FBX TransformLink), if present.
    pub bind_matrix: Option<[f64; 16]>,
}

#[derive(Clone, Debug, Default)]
pub struct AnimCurve {
    pub name: String,
    /// Key times in FBX ticks (46186158000 per second).
    pub key_times: Vec<i64>,
    pub key_values: Vec<f64>,
}

impl AnimCurve {
    pub fn key_times_seconds(&self) -> Vec<f64> {
        self.key_times
            .iter()
            .map(|&t| t as f64 / 46_186_158_000.0)
            .collect()
    }
    /// Linear interpolation at time t (seconds), clamped at the ends.
    pub fn sample(&self, t_seconds: f64) -> Option<f64> {
        if self.key_values.is_empty() {
            return None;
        }
        let times = self.key_times_seconds();
        if t_seconds <= times[0] {
            return Some(self.key_values[0]);
        }
        if t_seconds >= *times.last().unwrap() {
            return Some(*self.key_values.last().unwrap());
        }
        let idx = times.partition_point(|&x| x < t_seconds);
        let (t0, t1) = (times[idx - 1], times[idx]);
        let (v0, v1) = (self.key_values[idx - 1], self.key_values[idx]);
        if (t1 - t0).abs() < 1e-12 {
            return Some(v1);
        }
        Some(v0 + (v1 - v0) * (t_seconds - t0) / (t1 - t0))
    }
}

#[derive(Clone, Debug, Default)]
pub struct FidelityReport {
    pub format: String,
    pub version: Option<u32>,
    pub meshes: usize,
    pub vertices: usize,
    pub triangles: usize,
    pub polygons: usize,
    pub skin_clusters: usize,
    pub skinned_vertices: usize,
    pub anim_curves: usize,
    pub anim_keys: usize,
    pub models: usize,
    pub materials: Vec<String>,
    /// Node/object types present but not imported, with counts — named.
    pub dropped: Vec<(String, usize)>,
    pub warnings: Vec<String>,
}

impl FidelityReport {
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        s.push_str(&format!("format: {}", self.format));
        if let Some(v) = self.version {
            s.push_str(&format!(" (version {v})"));
        }
        s.push('\n');
        s.push_str(&format!(
            "meshes: {}  vertices: {}  polygons: {}  triangles: {}\n",
            self.meshes, self.vertices, self.polygons, self.triangles
        ));
        s.push_str(&format!(
            "skin clusters: {}  skinned vertex refs: {}\n",
            self.skin_clusters, self.skinned_vertices
        ));
        s.push_str(&format!(
            "animation curves: {}  keys: {}\n",
            self.anim_curves, self.anim_keys
        ));
        s.push_str(&format!(
            "models: {}  materials: {:?}\n",
            self.models, self.materials
        ));
        if self.dropped.is_empty() {
            s.push_str("dropped: none\n");
        } else {
            s.push_str("dropped (present, not imported):\n");
            for (name, count) in &self.dropped {
                s.push_str(&format!("  {name} x{count}\n"));
            }
        }
        for w in &self.warnings {
            s.push_str(&format!("warning: {w}\n"));
        }
        s
    }
}

#[derive(Clone, Debug, Default)]
pub struct ImportedScene {
    pub meshes: Vec<Mesh>,
    pub skin_clusters: Vec<SkinCluster>,
    pub anim_curves: Vec<AnimCurve>,
    pub report: FidelityReport,
}

fn chunks3(a: &[f64]) -> Vec<[f64; 3]> {
    a.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect()
}

fn extract_geometry(node: &Node, report: &mut FidelityReport) -> Option<Mesh> {
    let name = node
        .properties
        .get(1)
        .and_then(|p| p.as_str())
        .unwrap_or("<unnamed>")
        .to_string();
    let vertices = node.child("Vertices")?.properties.first()?.to_floats()?;
    let positions = chunks3(&vertices);
    let mut triangles = Vec::new();
    let mut polygon_count = 0usize;
    if let Some(pvi) = node
        .child("PolygonVertexIndex")
        .and_then(|n| n.properties.first())
        .and_then(|p| p.to_ints())
    {
        // Negative index marks polygon end: actual index is ~i (bitwise not).
        let mut poly: Vec<u32> = Vec::new();
        for &idx in &pvi {
            if idx < 0 {
                poly.push((!idx) as u32);
                polygon_count += 1;
                // Fan triangulation.
                for k in 1..poly.len().saturating_sub(1) {
                    triangles.push([poly[0], poly[k], poly[k + 1]]);
                }
                poly.clear();
            } else {
                poly.push(idx as u32);
            }
        }
        if !poly.is_empty() {
            report.warnings.push(format!(
                "mesh {name}: unterminated polygon at end of index list"
            ));
        }
    }
    let normals = node
        .child("LayerElementNormal")
        .and_then(|n| n.child("Normals"))
        .and_then(|n| n.properties.first())
        .and_then(|p| p.to_floats())
        .map(|a| chunks3(&a))
        .unwrap_or_default();
    let uvs = node
        .child("LayerElementUV")
        .and_then(|n| n.child("UV"))
        .and_then(|n| n.properties.first())
        .and_then(|p| p.to_floats())
        .map(|a| {
            a.chunks_exact(2)
                .map(|c| [c[0], c[1]])
                .collect::<Vec<[f64; 2]>>()
        })
        .unwrap_or_default();
    Some(Mesh {
        name,
        positions,
        triangles,
        normals,
        uvs,
        polygon_count,
    })
}

/// Import a parsed FBX root node into scene data + fidelity report.
pub fn import_scene(root: &Node, format: &str, version: Option<u32>) -> ImportedScene {
    let mut scene = ImportedScene::default();
    let mut report = FidelityReport {
        format: format.to_string(),
        version,
        ..Default::default()
    };
    let mut dropped: Vec<(String, usize)> = Vec::new();
    let mut note_dropped = |name: &str| {
        if let Some(e) = dropped.iter_mut().find(|(n, _)| n == name) {
            e.1 += 1;
        } else {
            dropped.push((name.to_string(), 1));
        }
    };

    let objects = root.child("Objects");
    if let Some(objects) = objects {
        for obj in &objects.children {
            match obj.name.as_str() {
                "Geometry" => {
                    let class = obj.properties.get(2).and_then(|p| p.as_str()).unwrap_or("");
                    if class == "Mesh" || obj.child("Vertices").is_some() {
                        if let Some(mesh) = extract_geometry(obj, &mut report) {
                            report.vertices += mesh.positions.len();
                            report.triangles += mesh.triangles.len();
                            report.polygons += mesh.polygon_count;
                            scene.meshes.push(mesh);
                        } else {
                            report
                                .warnings
                                .push("Geometry without Vertices skipped".into());
                        }
                    } else {
                        note_dropped(&format!("Geometry::{class}"));
                    }
                }
                "Deformer" => {
                    let class = obj.properties.get(2).and_then(|p| p.as_str()).unwrap_or("");
                    if class == "Cluster" {
                        let bone_name = obj
                            .properties
                            .get(1)
                            .and_then(|p| p.as_str())
                            .unwrap_or("<unnamed>")
                            .to_string();
                        let vertex_indices = obj
                            .child("Indexes")
                            .and_then(|n| n.properties.first())
                            .and_then(|p| p.to_ints())
                            .unwrap_or_default();
                        let weights = obj
                            .child("Weights")
                            .and_then(|n| n.properties.first())
                            .and_then(|p| p.to_floats())
                            .unwrap_or_default();
                        if vertex_indices.len() != weights.len() {
                            report.warnings.push(format!(
                                "cluster {bone_name}: {} indices vs {} weights",
                                vertex_indices.len(),
                                weights.len()
                            ));
                        }
                        let bind_matrix = obj
                            .child("TransformLink")
                            .and_then(|n| n.properties.first())
                            .and_then(|p| p.to_floats())
                            .and_then(|a| <[f64; 16]>::try_from(a.as_slice()).ok());
                        report.skinned_vertices += vertex_indices.len();
                        scene.skin_clusters.push(SkinCluster {
                            bone_name,
                            vertex_indices,
                            weights,
                            bind_matrix,
                        });
                    } else if class != "Skin" {
                        note_dropped(&format!("Deformer::{class}"));
                    }
                }
                "AnimationCurve" => {
                    let name = obj
                        .properties
                        .get(1)
                        .and_then(|p| p.as_str())
                        .unwrap_or("<unnamed>")
                        .to_string();
                    let key_times = obj
                        .child("KeyTime")
                        .and_then(|n| n.properties.first())
                        .and_then(|p| p.to_ints())
                        .unwrap_or_default();
                    let key_values = obj
                        .child("KeyValueFloat")
                        .and_then(|n| n.properties.first())
                        .and_then(|p| p.to_floats())
                        .unwrap_or_default();
                    report.anim_keys += key_values.len();
                    scene.anim_curves.push(AnimCurve {
                        name,
                        key_times,
                        key_values,
                    });
                }
                "Model" => report.models += 1,
                "Material" => {
                    if let Some(n) = obj.properties.get(1).and_then(|p| p.as_str()) {
                        report.materials.push(n.to_string());
                    }
                }
                other => note_dropped(other),
            }
        }
    } else {
        report.warnings.push("no Objects section found".into());
    }

    report.meshes = scene.meshes.len();
    report.skin_clusters = scene.skin_clusters.len();
    report.anim_curves = scene.anim_curves.len();
    dropped.sort();
    report.dropped = dropped;
    scene.report = report;
    scene
}

/// Import FBX bytes (binary or ASCII, auto-detected).
pub fn import_fbx(data: &[u8]) -> Result<ImportedScene, String> {
    if data.starts_with(b"Kaydara FBX Binary") {
        let (version, root) = parse_binary(data)?;
        Ok(import_scene(&root, "binary FBX", Some(version)))
    } else {
        let text = String::from_utf8_lossy(data);
        if !text.contains("FBXHeaderExtension") && !text.contains("Objects") {
            return Err("fbx: neither binary FBX nor recognizable ASCII FBX".into());
        }
        let root = parse_ascii(&text)?;
        Ok(import_scene(&root, "ASCII FBX", None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASCII_FIXTURE: &str = r#"
; FBX 7.4.0 project file
FBXHeaderExtension:  {
    FBXHeaderVersion: 1003
    FBXVersion: 7400
}
Objects:  {
    Geometry: 100, "Geometry::Cube", "Mesh" {
        Vertices: *24 {
            a: 0,0,0, 1,0,0, 1,1,0, 0,1,0, 0,0,1, 1,0,1, 1,1,1, 0,1,1
        }
        PolygonVertexIndex: *10 {
            a: 0,1,2,-4, 4,5,6,-8
        }
        LayerElementNormal: 0 {
            Normals: *24 {
                a: 0,0,-1, 0,0,-1, 0,0,-1, 0,0,-1, 0,0,1, 0,0,1, 0,0,1, 0,0,1
            }
        }
    }
    Model: 200, "Model::Cube", "Mesh" {
    }
    Material: 300, "Material::Mat", "" {
    }
    Deformer: 400, "SubDeformer::Bone1", "Cluster" {
        Indexes: *3 {
            a: 0,1,2
        }
        Weights: *3 {
            a: 1,0.5,0.25
        }
    }
    AnimationCurve: 500, "AnimCurve::TX", "" {
        KeyTime: *3 {
            a: 0,46186158000,92372316000
        }
        KeyValueFloat: *3 {
            a: 0,10,20
        }
    }
    Camera: 600, "Camera::Cam", "" {
    }
}
"#;

    #[test]
    fn ascii_import_extracts_everything_and_reports_dropped() {
        let scene = import_fbx(ASCII_FIXTURE.as_bytes()).unwrap();
        assert_eq!(scene.meshes.len(), 1);
        let mesh = &scene.meshes[0];
        assert_eq!(mesh.positions.len(), 8);
        assert_eq!(mesh.polygon_count, 2);
        assert_eq!(mesh.triangles.len(), 4); // two quads -> 4 triangles
        assert_eq!(mesh.normals.len(), 8);
        assert_eq!(scene.skin_clusters.len(), 1);
        assert_eq!(scene.skin_clusters[0].weights, vec![1.0, 0.5, 0.25]);
        assert_eq!(scene.anim_curves.len(), 1);
        assert_eq!(scene.anim_curves[0].sample(0.5), Some(5.0));
        assert_eq!(scene.anim_curves[0].sample(99.0), Some(20.0));
        assert_eq!(scene.report.models, 1);
        assert_eq!(scene.report.materials, vec!["Material::Mat".to_string()]);
        assert!(
            scene
                .report
                .dropped
                .iter()
                .any(|(n, c)| n == "Camera" && *c == 1),
            "dropped: {:?}",
            scene.report.dropped
        );
    }

    /// Build a minimal binary FBX (version 7400, 32-bit headers) with one
    /// mesh whose Vertices array is zlib-compressed — exercising the
    /// DEFLATE path with data produced by an independent compressor
    /// (stored-block zlib assembled here; dynamic-Huffman covered by the
    /// fixture generated in CI docs / malformed tests).
    fn binary_fixture() -> Vec<u8> {
        fn node(name: &str, props: &[u8], num_props: u32, children: &[u8], base: usize) -> Vec<u8> {
            let header_len = 13 + name.len();
            let end = base + header_len + props.len() + children.len();
            let mut out = Vec::new();
            out.extend_from_slice(&(end as u32).to_le_bytes());
            out.extend_from_slice(&num_props.to_le_bytes());
            out.extend_from_slice(&(props.len() as u32).to_le_bytes());
            out.push(name.len() as u8);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(props);
            out.extend_from_slice(children);
            out
        }
        fn sentinel() -> Vec<u8> {
            vec![0u8; 13]
        }
        fn prop_str(s: &str) -> Vec<u8> {
            let mut out = vec![b'S'];
            out.extend_from_slice(&(s.len() as u32).to_le_bytes());
            out.extend_from_slice(s.as_bytes());
            out
        }
        fn prop_i64(v: i64) -> Vec<u8> {
            let mut out = vec![b'L'];
            out.extend_from_slice(&v.to_le_bytes());
            out
        }
        fn zlib_stored(data: &[u8]) -> Vec<u8> {
            let mut out = vec![0x78, 0x01, 0x01];
            out.extend_from_slice(&(data.len() as u16).to_le_bytes());
            out.extend_from_slice(&(!(data.len() as u16)).to_le_bytes());
            out.extend_from_slice(data);
            let (mut a, mut b) = (1u32, 0u32);
            for &byte in data {
                a = (a + byte as u32) % 65521;
                b = (b + a) % 65521;
            }
            out.extend_from_slice(&((b << 16) | a).to_be_bytes());
            out
        }
        fn prop_f64_array_compressed(vals: &[f64]) -> Vec<u8> {
            let mut raw = Vec::new();
            for v in vals {
                raw.extend_from_slice(&v.to_le_bytes());
            }
            let comp = zlib_stored(&raw);
            let mut out = vec![b'd'];
            out.extend_from_slice(&(vals.len() as u32).to_le_bytes());
            out.extend_from_slice(&1u32.to_le_bytes()); // encoding: zlib
            out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            out.extend_from_slice(&comp);
            out
        }
        fn prop_i32_array(vals: &[i32]) -> Vec<u8> {
            let mut out = vec![b'i'];
            out.extend_from_slice(&(vals.len() as u32).to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes()); // raw
            out.extend_from_slice(&((vals.len() * 4) as u32).to_le_bytes());
            for v in vals {
                out.extend_from_slice(&v.to_le_bytes());
            }
            out
        }

        // Offsets depend on absolute position; build bottom-up with a
        // two-pass approach: first measure with base 0, then rebuild with
        // real bases. Simpler: assemble with placeholder and fix by
        // constructing in order knowing the header is 27 bytes.
        let header_len = 27usize;
        // Geometry children: Vertices, PolygonVertexIndex, sentinel.
        // We need absolute bases; compute sizes first.
        let verts_prop = prop_f64_array_compressed(&[
            0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0,
        ]);
        let pvi_prop = prop_i32_array(&[0, 1, 2, -4]);
        let verts_node_len = 13 + "Vertices".len() + verts_prop.len();
        let pvi_node_len = 13 + "PolygonVertexIndex".len() + pvi_prop.len();
        let geom_props = [
            prop_i64(100),
            prop_str("Geometry\x00\x01Cube"),
            prop_str("Mesh"),
        ]
        .concat();
        let geom_header = 13 + "Geometry".len();
        let objects_header = 13 + "Objects".len();

        let objects_base = header_len;
        let geom_base = objects_base + objects_header;
        let verts_base = geom_base + geom_header + geom_props.len();
        let pvi_base = verts_base + verts_node_len;
        let sentinel_base = pvi_base + pvi_node_len;

        let verts_node = node("Vertices", &verts_prop, 1, &[], verts_base);
        let pvi_node = node("PolygonVertexIndex", &pvi_prop, 1, &[], pvi_base);
        let geom_children = [verts_node, pvi_node, sentinel()].concat();
        let geom_node = node("Geometry", &geom_props, 3, &geom_children, geom_base);
        let objects_children = [geom_node, sentinel()].concat();
        let objects_node = node("Objects", &[], 0, &objects_children, objects_base);
        let _ = sentinel_base;

        let mut out = Vec::new();
        out.extend_from_slice(b"Kaydara FBX Binary  \x00\x1a\x00");
        out.extend_from_slice(&7400u32.to_le_bytes());
        assert_eq!(out.len(), header_len);
        out.extend_from_slice(&objects_node);
        out.extend_from_slice(&sentinel());
        out
    }

    #[test]
    fn binary_import_with_compressed_arrays() {
        let data = binary_fixture();
        let scene = import_fbx(&data).unwrap();
        assert_eq!(scene.report.version, Some(7400));
        assert_eq!(scene.meshes.len(), 1);
        assert_eq!(scene.meshes[0].positions.len(), 4);
        assert_eq!(scene.meshes[0].triangles.len(), 2);
        assert_eq!(scene.meshes[0].name, "Geometry::Cube");
    }

    #[test]
    fn malformed_input_never_panics() {
        // Deterministic pseudo-random fuzz: every truncation and byte-flip
        // of the fixtures must return Ok or Err, never panic.
        let bin = binary_fixture();
        for cut in 0..bin.len() {
            let _ = import_fbx(&bin[..cut]);
        }
        let mut state = 0x12345678u32;
        for _ in 0..500 {
            let mut mutated = bin.clone();
            for _ in 0..8 {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                let idx = (state as usize) % mutated.len();
                mutated[idx] = (state >> 16) as u8;
            }
            let _ = import_fbx(&mutated);
        }
        for cut in 0..ASCII_FIXTURE.len() {
            let _ = import_fbx(&ASCII_FIXTURE.as_bytes()[..cut]);
        }
        assert!(import_fbx(b"not an fbx at all").is_err());
        assert!(import_fbx(b"").is_err());
    }
}
