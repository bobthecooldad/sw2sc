//! Compares extend_bsurface against the Python's output (out/ext-test.json).
use sw2sc_core::nurbs::{extend_bsurface, Surface};

fn main() {
    let txt = std::fs::read_to_string("out/ext-test.json").unwrap();
    let d: serde_json::Value = serde_json::from_str(&txt).unwrap();
    let pu = d["pu"].as_u64().unwrap() as usize;
    let pv = d["pv"].as_u64().unwrap() as usize;
    let u: Vec<f64> = d["U"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
    let v: Vec<f64> = d["V"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
    let g: Vec<Vec<[f64; 3]>> = d["G"].as_array().unwrap().iter().map(|row| {
        row.as_array().unwrap().iter().map(|p| {
            let a = p.as_array().unwrap();
            [a[0].as_f64().unwrap(), a[1].as_f64().unwrap(), a[2].as_f64().unwrap()]
        }).collect()
    }).collect();
    let s = Surface::new(pu, pv, u, v, g, None).unwrap();
    let ext = extend_bsurface(&s, 3.0);
    let dom = ext.domain();
    let ed = &d["ext_domain"];
    let py_dom = ((ed[0][0].as_f64().unwrap(), ed[0][1].as_f64().unwrap()), (ed[1][0].as_f64().unwrap(), ed[1][1].as_f64().unwrap()));
    println!("rust domain {:?} {:?}  py {:?} {:?}", dom.0, dom.1, py_dom.0, py_dom.1);
    let samples = d["samples"].as_array().unwrap();
    let mut worst = 0.0f64;
    for (i, row) in samples.iter().enumerate() {
        for (j, p) in row.as_array().unwrap().iter().enumerate() {
            let uu = dom.0 .0 + (dom.0 .1 - dom.0 .0) * i as f64 / 6.0;
            let vv = dom.1 .0 + (dom.1 .1 - dom.1 .0) * j as f64 / 6.0;
            let r = ext.at(uu, vv);
            let a = p.as_array().unwrap();
            let py = [a[0].as_f64().unwrap(), a[1].as_f64().unwrap(), a[2].as_f64().unwrap()];
            let dd = ((r[0]-py[0]).powi(2) + (r[1]-py[1]).powi(2) + (r[2]-py[2]).powi(2)).sqrt();
            worst = worst.max(dd);
        }
    }
    println!("max sample deviation rust vs python (m): {worst:.3e}");
}
