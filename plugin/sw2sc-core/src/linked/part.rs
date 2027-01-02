use super::*;

/// `a` after `b`, both `m[column][row]`.
pub(super) fn compose(a: &Value, b: &[[f64; 4]; 4]) -> Value {
    let a = |c: usize, r: usize| a[c][r].as_f64().unwrap_or(0.0);
    json!(std::array::from_fn::<[f64; 4], 4, _>(|c| std::array::from_fn(|r| (0..4).map(|k| a(k, r) * b[c][k]).sum())))
}

pub(super) fn write_part(doc: &Doc, folder: &Path, options: &Options, runner: &Runner) -> PartDone {
    let mut done = PartDone::default();
    // no file, or no telling which of its solids is this size: the library's fastener is nearer
    if (doc.source.is_none() || doc.undetermined) && library_part(doc, folder, runner, &mut done) {
        return done;
    }
    let Some(source) = &doc.source else { return done };
    // whether the solid is the one of the configuration placed
    let mut own = false;
    let made = SwFile::open(source).map_err(|e| e.to_string()).and_then(|mut sw| {
        own = doc.solid_of.is_some_and(|c| keep_configuration(&mut sw, c));
        if doc.undetermined {
            done.unsure = true;
            done.notes.push(note("Configuration's solid not determined", &doc.name, format!("the part file doesn't tell which of its solids is {}, the configuration placed; its first is used", doc.configuration)));
        }
        let made = if options.features {
            with_tree(&sw, doc, options.part_time, &runner.cli, &mut done.notes)
        } else {
            convert_solid(&sw, &doc.name, &doc.file, &mut CliEvaluator::new(&runner.cli))
        };
        made.map_err(|why| {
            // (a colour, placed as a part without a solid: the finish of what it is placed in)
            let mut one = json!({"components": [{"id": 1, "name": doc.name}], "metadata": {}});
            crate::props::apply(&sw, &mut one, &[], METADATA_KEY);
            done.colour = colour_of(&one["components"][0]);
            why
        })
    });
    let (design, report) = match made {
        Ok(m) => m,
        Err(why) => {
            if done.colour.is_none() {
                done.notes.push(note("Part without geometry", &doc.name, why));
            }
            return done;
        }
    };
    done.tree = report.tree;
    let mut design = as_part_file(design);
    if own {
        design["metadata"][METADATA_KEY]["configuration"] = json!(doc.configuration);
    }
    for (severity, title, _, message, code) in &report.items {
        if severity == "degraded" || ["faces_left_out", "tree_mismatch"].contains(&code.as_str()) {
            done.notes.push(note(title, &doc.name, message.clone()));
        }
    }
    let work = runner.dir.join(format!("part-{}.solidcraft", runner.n.fetch_add(1, Ordering::Relaxed)));
    let saved = std::fs::write(&work, design.to_string()).map_err(|e| e.to_string()).and_then(|_| {
        runner.run(Some(&work), &[
            json!({"command": "document.inspect", "params": {"measure": true, "bodies": true, "sketch_counts": false, "history": false}}),
            json!({"command": "file.save_as", "params": {"path": folder.join(&doc.out), "overwrite": true}}),
        ])
    });
    let _ = std::fs::remove_file(&work);
    match saved {
        Ok(r) => {
            done.bodies = r[0]["bodies"].as_array().map_or(0, Vec::len);
            // SolidCraft can refuse a solid and still save the file, empty or short of a body:
            // that has to be said, or the part just disappears from the assembly
            let refused = refusal(&r[0]["timeline"]);
            if done.bodies == 0 || refused.is_some() {
                done.unsure = true;
                let why = refused.unwrap_or_else(|| "it shows no body".into());
                done.notes.push(note("Part SolidCraft couldn't build", &doc.name, why));
            }
            // the solid against the box SolidWorks saved for the configuration: placements and
            // body counts would be the same with another configuration's solid. Only where the
            // file has several: with one there is nothing to mix up, and the box of an assembly
            // saved before the part was last changed would be reported as a fault
            if let (true, Some(want), Some(have)) = (doc.several, doc.bounds, bounds_of(&r[0]["bodies"])) {
                if !fits(&have, &want) {
                    if library_part(doc, folder, runner, &mut done) {
                        return done;
                    }
                    done.unsure = true;
                    done.notes.push(note("Not the size SolidWorks saved", &doc.name, format!("its solid runs {}, SolidWorks' box for {} {}", spans(&have), doc.configuration, spans(&want))));
                }
            }
        }
        Err(why) => done.notes.push(note("Part not written", &doc.name, why)),
    }
    done
}

/// The first error in the timeline of `document.inspect`'s reply.
pub(super) fn refusal(timeline: &Value) -> Option<String> {
    timeline.as_array()?.iter().find_map(|f| f["error"].as_str()).map(|e| e.chars().take(400).collect())
}

/// The box around the bodies of `document.inspect`'s reply: the lower corner, then the upper.
pub(super) fn bounds_of(bodies: &Value) -> Option<[f64; 6]> {
    let mut all: Option<[f64; 6]> = None;
    for b in bodies.as_array()? {
        let corner = |end: &str, k: usize| b["bbox"][end][k].as_f64();
        let one = [corner("min", 0)?, corner("min", 1)?, corner("min", 2)?, corner("max", 0)?, corner("max", 1)?, corner("max", 2)?];
        all = Some(all.map_or(one, |a| std::array::from_fn(|k| if k < 3 { a[k].min(one[k]) } else { a[k].max(one[k]) })));
    }
    all
}

/// Whether a solid's box agrees with the one SolidWorks saved, side by side: a smaller solid of
/// another configuration would lie inside it.
pub(super) fn fits(have: &[f64; 6], want: &[f64; 6]) -> bool {
    let size = (0..3).map(|k| want[k + 3] - want[k]).fold(0.0, f64::max);
    let tolerance = 0.3 + 0.02 * size;
    (0..6).all(|k| (have[k] - want[k]).abs() <= tolerance)
}

/// Both corners: a solid of the right size can still lie elsewhere.
pub(super) fn spans(b: &[f64; 6]) -> String {
    format!("from ({:.1}, {:.1}, {:.1}) to ({:.1}, {:.1}, {:.1}) mm", b[0], b[1], b[2], b[3], b[4], b[5])
}

/// The largest difference between two placements' numbers.
pub(super) fn apart(a: &Value, b: &Value) -> f64 {
    let n = |v: &Value| -> Vec<f64> { v.as_array().into_iter().flatten().flat_map(|c| c.as_array().into_iter().flatten().filter_map(Value::as_f64)).collect() };
    let (a, b) = (n(a), n(b));
    if a.len() != 16 || b.len() != 16 {
        return f64::INFINITY;
    }
    a.iter().zip(&b).map(|(x, y)| (x - y).abs()).fold(0.0, f64::max)
}

/// `m[column][row]` as the twelve numbers `component.insert_design` takes, row by row.
pub(super) fn row_major(m: &Value) -> Vec<Value> {
    (0..3).flat_map(|r| (0..4).map(move |c| m[c][r].clone())).collect()
}
