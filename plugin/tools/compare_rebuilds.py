"""Rebuild parts with the Rust port and the Python, against the same reference solid, and
compare: matched or not, and the design found."""
import glob, json, os, subprocess, sys, tempfile, time
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(os.path.dirname(HERE)))
sys.path.insert(0, HERE)
from sw2sc import features, solidcraft, verify  # noqa: E402
from sw2sc.swfile import SwFile  # noqa: E402
from compare_features import diff  # noqa: E402

EXE = os.environ.get("SW2SC_REBUILD_ONE") or os.path.join(
    os.environ.get("CARGO_TARGET_DIR", os.path.join(os.path.dirname(HERE), "target")),
    "release", "examples", "rebuild_one.exe" if os.name == "nt" else "rebuild_one")
tmp = tempfile.mkdtemp()
files = sorted(p for a in sys.argv[1:] for p in (glob.glob(os.path.join(a, "*.SLDPRT")) if os.path.isdir(a) else [a]))
failed = 0
for p in files:
    feats = features.read(SwFile(p))
    if not feats or not verify.fully_decoded(feats):
        print("UNVERIFIED", os.path.basename(p), "feature tree is incomplete"); failed += 1; continue
    ref, _ = solidcraft.convert(p, feature_tree=False)
    rp = os.path.join(tmp, "ref.json"); json.dump(ref, open(rp, "w"))
    t = time.time(); py = verify.rebuild(feats, ref, os.path.splitext(os.path.basename(p))[0]); tp = time.time() - t
    out = subprocess.run([EXE, p, rp], capture_output=True, text=True, encoding="utf-8")
    try:
        rs = json.loads(out.stdout.strip().splitlines()[-1])
    except Exception:  # noqa: BLE001
        print("RUST FAILED", os.path.basename(p), out.stderr[-800:]); failed += 1; continue
    # Two absent designs cannot establish conversion or design parity.
    same_design = bool(py and rs.get("matched") and rs.get("design") and
                       diff(json.loads(json.dumps(py)), rs["design"], "") is None)
    if not same_design:
        failed += 1
    print(f"{os.path.basename(p):40s} python {'match' if py else 'no':5s} {tp:6.1f}s   rust {'match' if rs['matched'] else 'no':5s} {rs['seconds']:6.1f}s  tries {rs['tries']:3d}  same design: {same_design}", flush=True)

sys.exit(1 if failed or not files else 0)
