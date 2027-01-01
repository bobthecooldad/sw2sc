use super::*;

/// One placed instance inside a definition.
#[derive(Clone, Debug)]
pub struct Instance {
    pub name: String,
    pub number: i64,
    /// The definition placed (`swModel` id).
    pub model: String,
    pub suppressed: bool,
    pub hidden: bool,
    /// 16 numbers as stored (metres).
    pub transform: Vec<f64>,
}

/// A part or subassembly definition.
#[derive(Clone, Debug)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub configuration: String,
    /// SolidWorks' id of the configuration.
    pub configuration_id: Option<usize>,
    /// The box SolidWorks saved for this configuration, in the part's own coordinates, mm:
    /// the lower corner, then the upper. It is rough, and may be larger than the solid.
    pub bounds: Option<[f64; 6]>,
    /// The file as SolidWorks saved its path (another computer's, mostly).
    pub file: String,
    /// `PART` or `ASSEMBLY`.
    pub doc_type: String,
    pub instances: Vec<Instance>,
}

#[derive(Clone, Debug)]
pub struct Tree {
    pub models: HashMap<String, Model>,
    pub root: String,
}

pub(crate) fn attrs(tag: &str) -> HashMap<String, String> {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r#"(\w+)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap());
    re.captures_iter(tag).map(|c| {
        let value = c.get(2).or_else(|| c.get(3)).unwrap().as_str();
        (c[1].to_string(), unescape(value))
    }).collect()
}

/// The assembly's component tree, or None when the file has none.
pub fn tree(sw: &SwFile) -> Option<Tree> {
    parse_tree(&sw.xml("swXmlContents/COMPINSTANCETREE")?)
}

pub fn parse_tree(xml: &str) -> Option<Tree> {
    let files: HashMap<String, HashMap<String, String>> = Regex::new(r"<swFile\b[^>]*>").unwrap().find_iter(xml).map(|m| attrs(m.as_str())).filter_map(|a| Some((a.get("id")?.clone(), a))).collect();
    let mut models = HashMap::new();
    let mut model_order = Vec::new();
    let model_re = Regex::new(r"(?s)<swModel\b([^>]*?)(/>|>(.*?)</swModel>)").unwrap();
    let ref_re = Regex::new(r"<swReference\b[^>]*>").unwrap();
    for m in model_re.captures_iter(xml) {
        let a = attrs(&m[1]);
        let f = a.get("swFileRef").and_then(|r| files.get(r));
        let instances = m.get(3).map_or(vec![], |body| {
            ref_re
                .find_iter(body.as_str())
                .map(|r| {
                    let r = attrs(r.as_str());
                    // Keep an invalid transform distinct from an absent (identity) one.
                    let t: Vec<f64> = r.get("swTransform").map_or_else(Vec::new, |s| {
                        s.split_whitespace().map(str::parse).collect::<Result<Vec<_>, _>>()
                            .ok().filter(|t| t.len() == 16).unwrap_or_else(|| vec![f64::NAN])
                    });
                    Instance {
                        name: r.get("swName").cloned().unwrap_or_default(),
                        number: r.get("swReferenceNumber").and_then(|n| n.parse().ok()).unwrap_or(0),
                        model: r.get("swModelRef").cloned().unwrap_or_default(),
                        suppressed: r.get("swSuppressed").map(String::as_str) == Some("YES"),
                        hidden: r.get("swHidden").map(String::as_str) == Some("YES"),
                        transform: t,
                    }
                })
                .collect()
        });
        let md = Model {
            id: a.get("id").cloned().unwrap_or_default(),
            name: a.get("swName").cloned().unwrap_or_default(),
            configuration: a.get("swConfigurationName").cloned().unwrap_or_default(),
            configuration_id: a.get("swConfigurationId").and_then(|n| n.parse().ok()),
            bounds: a.get("swBoundingBox").and_then(|b| {
                let v: Vec<f64> = b.split_whitespace().filter_map(|n| n.parse::<f64>().ok()).map(|n| n * 1000.0).collect();
                <[f64; 6]>::try_from(v).ok().filter(|v| v.iter().all(|n| n.is_finite()) && (0..3).all(|k| v[k] <= v[k + 3]))
            }),
            file: f.and_then(|f| f.get("swPath")).cloned().unwrap_or_default(),
            doc_type: f.and_then(|f| f.get("swDocType")).cloned().unwrap_or_default(),
            instances,
        };
        if !models.contains_key(&md.id) {
            model_order.push(md.id.clone());
        }
        models.insert(md.id.clone(), md);
    }
    // the root: the most recent configuration's model, else the one nobody places
    let confs: Vec<HashMap<String, String>> = Regex::new(r"<swConfiguration\b[^>]*>").unwrap().find_iter(xml).map(|m| attrs(m.as_str())).collect();
    let root = confs
        .iter()
        .find(|c| c.get("swMostRecentConfiguration").map(String::as_str) == Some("YES") && c.get("swModelRef").is_some_and(|m| models.contains_key(m)))
        .or_else(|| confs.iter().find(|c| c.get("swModelRef").is_some_and(|m| models.contains_key(m))))
        .and_then(|c| c.get("swModelRef").cloned())
        .or_else(|| {
            let used: HashSet<&String> = models.values().flat_map(|m| m.instances.iter().map(|i| &i.model)).collect();
            model_order.iter().find(|k| !used.contains(k)).or_else(|| model_order.first()).cloned()
        })?;
    Some(Tree { models, root })
}

/// The streams of an assembly file its conversion reads: its tree and features
/// (`swXmlContents/...`), its properties (`docProps/...`) and its mates (`...MatesList`). The
/// rest (display data, previews) can run to hundreds of megabytes.
pub fn assembly_stream(name: &str) -> bool {
    name.starts_with("swXmlContents/") || name.starts_with("docProps/") || name.ends_with("MatesList")
}

/// The file name of a path SolidWorks saved (with either kind of slash).
pub fn basename(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// Where to look below the assembly's folder for a file SolidWorks saved outside it: the saved
/// path's ends with at least one folder, longest first, without its drive (`…\bought\maker\
/// a.sldprt`: `…/bought/maker/a.sldprt` … `maker/a.sldprt`). The assembly and its parts are
/// often saved in folder trees that share nothing but the drive (a synced desktop, a document
/// library), so where both meet tells nothing.
pub fn saved_path_ends(file: &str) -> Vec<String> {
    let f: Vec<&str> = file.split(['\\', '/']).filter(|s| !s.is_empty() && !s.ends_with(':')).collect();
    (0..f.len().saturating_sub(1)).map(|k| f[k..].join("/")).collect()
}

/// Where to look below the root assembly's folder for a file its tree names, in turn: the
/// file's path below the root's folder when SolidWorks saved it there, the saved path's ends
/// (`saved_path_ends`), its bare name. A name can stand for different files in different
/// folders (a copy of a subassembly with older parts); the saved path tells which one
/// SolidWorks opened.
pub fn lookup_paths(root_file: &str, file: &str) -> Vec<String> {
    let root_dir = root_file.rsplit_once(['\\', '/']).map_or(String::new(), |(d, _)| d.to_lowercase().replace('/', "\\"));
    let lower = file.to_lowercase().replace('/', "\\");
    let mut out = Vec::new();
    if !root_dir.is_empty() && lower.starts_with(&format!("{root_dir}\\")) {
        // (cut by folders, not bytes: lowercasing can change a name's length)
        let below: Vec<&str> = file.split(['\\', '/']).skip(root_dir.matches('\\').count() + 1).collect();
        out.push(below.join("/"));
    }
    out.extend(saved_path_ends(file));
    out.push(basename(file).to_string());
    // (a saved path never leads out of the folder searched)
    out.retain(|p| !p.split('/').any(|s| s == ".."));
    out
}

/// The parts not found, as (those SolidWorks saved outside the assembly's folder, each with the
/// folder it was saved in; the others' file names), each sorted and once.
pub(super) fn split_missing(root_file: &str, missing: Vec<String>) -> (Vec<String>, Vec<String>) {
    let dir_of = |p: &str| -> Vec<String> {
        let mut v: Vec<String> = p.split(['\\', '/']).filter(|s| !s.is_empty()).map(String::from).collect();
        v.pop();
        v
    };
    let root = dir_of(root_file);
    let (mut outside, mut absent) = (Vec::new(), Vec::new());
    for f in missing {
        let dir = dir_of(&f);
        let common = root.iter().zip(&dir).take_while(|(a, b)| a.to_lowercase() == b.to_lowercase()).count();
        // (outside: below a folder the assembly isn't in, where both paths share the drive)
        if !root.is_empty() && common > 0 && common < root.len() {
            outside.push(format!("{} (saved in {})", basename(&f), dir.join("\\")));
        } else {
            absent.push(basename(&f).to_string());
        }
    }
    for v in [&mut outside, &mut absent] {
        v.sort();
        v.dedup();
    }
    (outside, absent)
}

pub(crate) fn stem(path: &str) -> String {
    let b = basename(path);
    b.rsplit_once('.').map_or(b, |(s, _)| s).to_string()
}

/// SolidWorks' transform as SolidCraft's occurrence transform (mm), made orthonormal where the
/// stored numbers carry noise; None when it isn't a placement (a scale or a mirror).
pub fn placement(t: &[f64]) -> Option<Value> {
    if t.is_empty() {
        return Some(json!([[1.0, 0, 0, 0], [0, 1.0, 0, 0], [0, 0, 1.0, 0], [0, 0, 0, 1.0]]));
    }
    if t.len() != 16 || t.iter().any(|v| !v.is_finite()) || t[12..15].iter().any(|v| v.abs() > 1e6) {
        return None;
    }
    let col = |c: usize| [t[4 * c], t[4 * c + 1], t[4 * c + 2]];
    let ax = [col(0), col(1), col(2)];
    // Correct small numerical drift only. Reflections and scales cannot be
    // represented by an occurrence rotation.
    if ax.iter().any(|&v| (dot(v, v) - 1.0).abs() > 1e-4)
        || [(0, 1), (0, 2), (1, 2)].iter().any(|&(i, j)| dot(ax[i], ax[j]).abs() > 1e-4)
        || dot(cross(ax[0], ax[1]), ax[2]) <= 0.0
    {
        return None;
    }
    let norm = |v: [f64; 3]| {
        let n = dot(v, v).sqrt();
        (n > 0.0).then(|| v.map(|x| x / n))
    };
    let x = norm(col(0))?;
    let y0 = col(1);
    let d = x[0] * y0[0] + x[1] * y0[1] + x[2] * y0[2];
    let y = norm([y0[0] - d * x[0], y0[1] - d * x[1], y0[2] - d * x[2]])?;
    let z = [x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]];
    Some(json!([[x[0], x[1], x[2], 0.0], [y[0], y[1], y[2], 0.0], [z[0], z[1], z[2], 0.0], [t[12] * 1000.0, t[13] * 1000.0, t[14] * 1000.0, 1.0]]))
}
