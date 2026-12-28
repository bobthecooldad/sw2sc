# sw2sc — SolidWorks to SolidCraft converter

Converts SolidWorks part (`.sldprt`) and assembly (`.sldasm`) files into
[SolidCraft](https://github.com/tangency-labs/solidcraft) designs (`.solidcraft`),
keeping the model **structure**.

Development links [Roadmap](ROADMAP.md) · [Working log](docs/development-status.md) ·
[Open issues and investigations](ISSUES.md)

* **Clean-room.** Reads the files directly. It does not use the SolidWorks API or
  SDK, needs no SolidWorks licence, and contains no proprietary code. File layouts
  come from public specifications (Microsoft MS-CFB and MS-OLEPS, the Office
  custom-properties schema) and from studying sample files. See `docs/clean-room.md`.
* **Python reader.** Python 3.9+ standard library. Verified feature rebuilds also require `solidcraft-cli`.

## Usage

Double-click `Vault.cmd` to open the vault window (see `docs/vault.md`), or use the command line:

```bash
python -m sw2sc convert "My Assembly.SLDASM"            # writes My Assembly.solidcraft next to it
python -m sw2sc convert part.sldprt -o out/part.solidcraft
python -m sw2sc inspect "My Assembly.SLDASM"            # print what is read: tree, features, properties
python -m sw2sc survey folder1 folder2                   # convert everything, write logs/survey-<version>.md
python -m sw2sc vault import "D:\CAD" "D:\Vault"         # folder tree -> Git vault of linked designs (docs/vault.md)
python -m unittest discover -s tests                     # tests
python tools/check_steps.py <solidcraft-cli> out/step    # open converted STEP files in SolidCraft
python tools/feature_check.py <folder> --jobs 8          # rebuild feature trees in parallel, compare with each solid
python tools/rebuild_triage.py <folder> --names A,B --jobs 8  # where parts' rebuilds stop
```

Keep referenced part files next to the assembly or in its subfolders. Saved path suffixes help distinguish
repeated filenames. Ambiguous references remain unresolved. Without the files the
structure still converts, but those parts' properties and feature trees are missing.

## What is migrated

The latest released version is 0.19.2. See the [changelog](CHANGELOG.md) for changes since that release.

The Python converter handles parts and assemblies. The Rust plugin opens `.sldprt` and
`.sldasm` files directly in SolidCraft (below). Assembly conversion is also available
through the Python command line.

| SolidWorks | SolidCraft |
|---|---|
| Assembly tree and nested subassemblies | Components and occurrences. Repeated definitions share a component. Assembly traversal has depth and size limits. |
| Instance placement and number (`bearing<3>`) | Occurrence with a `transform` in millimetres and a name such as `bearing:3`. Root occurrences are grounded. |
| Hidden or suppressed instances | Occurrence paths in `visibility.hidden_occurrences`. Suppressed instances are also reported. |
| Custom properties | The Python converter maps recognized fields to `metadata` and other values to `properties` where available. |
| Sketches and dimensions | Supported points, lines, arcs, circles, construction geometry, dimensions and relations become editable sketch data and model parameters when the tree rebuilds. |
| Part features | Supported cases include bosses and cuts, including planar up-to-next and thin cuts, revolves, fillets, chamfers, holes, mirrors, patterns, sweeps, shells, threads and domes. Converted depths and sketch dimensions can be model parameters. |
| Saved part solid | The converter checks the rebuilt tree against the solid saved in the file. Checks include volume, area and bounding box at a 0.1% tolerance, plus geometric comparison. If rebuilding cannot be verified, it keeps the imported solid when available. |
| Feature history and document information | `io.sw2sc.solidworks` metadata records source information and feature status. The Python reader also records available material, configuration names and feature details. Import reports identify features that remain TBD. |

The Python feature-tree check requires `solidcraft-cli`. The plugin uses SolidCraft's
evaluation interface. Assembly components are imported as solids by the Python
assembly conversion. Keep referenced files available for their geometry and properties.

Imported geometry is reconstructed from the Parasolid data saved in the part and
written as a STEP Import feature. Some surfaces are approximated or omitted, which
can leave an open body. Conversion reports describe these losses. Use `--no-geometry`
for structure and properties only.

**Current limits** include some assembly mate and pattern layouts, independent configuration
models, and some feature and surface layouts. The converters retain saved placements when
a joint or pattern cannot be verified. See [ISSUES.md](ISSUES.md) and
[ROADMAP.md](ROADMAP.md) for current work.

**Known limitation: swept round bars.** SolidWorks can save the bends of a circle swept along
arcs as spline surfaces a few thousandths of a millimetre off the true shape. The rebuilt tree
uses the true shape, so its volume can differ from the saved solid by a few thousandths of a
percent. The converter accepts up to 0.005% for such files (0.001% otherwise).

## SolidCraft plugin: open `.sldprt` and `.sldasm` files directly

`plugin/` is the same converter in Rust, built as a SolidCraft importer plugin: File › Open
in SolidCraft offers SolidWorks parts and opens each one as a new design with its feature tree,
after checking that the rebuilt tree matches the part's own solid (through SolidCraft's
`evaluate` interface). Where it doesn't yet, the part comes in as its solid and the import
report lists what isn't converted.

**Download:** the latest `sw2sc-<version>.zip` is on the
[Releases](https://github.com/bobthecooldad/sw2sc/releases/latest) page. Every push is built and
tested; a new number in `VERSION` on `main` publishes a release (see `.github/workflows/build.yml`).

To build it yourself (Rust with the `wasm32-unknown-unknown` target, and `wasm-tools`):

```powershell
rustup target add wasm32-unknown-unknown
cargo install wasm-tools
powershell -File plugin/build.ps1      # writes plugin/sw2sc.zip
```

Install in SolidCraft: Preferences › Plugins › Install plugin…, choose `plugin/sw2sc.zip`, and
allow the memory it asks for and reading the folder of the file you open.

Assemblies (`.sldasm`) open with their parts from that folder, placed as SolidWorks placed
them, with the part number and description (Benennung) of each part and subassembly, and their
own mates as joints: coincident, distance, parallel, concentric, angle and perpendicular, slot
(pin-slot), a cylinder on, off or tangent to a plane (line-on-plane) and lock (rigid); distances
and angles as parameters. Supported linear and circular component patterns become
SolidCraft component patterns.
Every joint is checked to leave each part where SolidWorks placed it; the import report lists
the mates left out and why (most: mates left over in the file from an earlier state of the
assembly).

### Rounds that differ slightly

Where an inside round (a fillet at the foot of a boss, say) is wider than the face it runs onto,
SolidWorks keeps that face's edge and ends the round on it. SolidCraft carries the side face on
up and trims the round with it. That leaves a very small step, and a volume a little different
from the original:

![A cut through the corner: SolidCraft's round ends slightly above the top edge, SolidWorks' on it](docs/images/round-past-an-edge.svg)

The plugin normally rejects such a rebuild and opens the part as its solid. To keep the feature
tree instead, tick **Keep the feature tree when a round differs slightly** in the import dialog
(off by default). The tree is then kept when it has a fillet and is within 0.01% of the part's
volume, and the import report says by how much it differs. The box does not change how
SolidCraft builds the round, and it does not check that the whole difference is at the round.

### Keeping the tree when the rebuild fails

Where the rebuild can't match the part, it opens as its imported solid. To get the editable tree
instead, as far as it builds, tick **Keep the tree when the rebuild fails** in the import dialog
(off by default). With the Python converter:

```powershell
python -m sw2sc convert "Part.SLDPRT" --keep-tree
```

The plugin usually keeps more of the tree than the Python converter does, so prefer the plugin.

**The shape will not match the original.** The import report says so and names:

- *Suppressed* features: in the tree, but SolidCraft couldn't build them. Unsuppress one, edit
  it (a smaller radius, other edges) and rebuild.
- Features *not in the tree*: they couldn't be written at all. Model those by hand.

Testing it: open the part with the box ticked, then send the import report's messages, the
SolidCraft version, and which named features you could repair by hand.

With the box ticked the search for an exact rebuild gets about two thirds of its usual time, and
the rest builds the partial tree. A part that only converts after a very long search can
therefore come in as a partial tree; open it with the box unticked to get the full search.

## Large assemblies: a folder of linked files

A large assembly opened as one design holds every part's geometry in one file. `sw2sc-linked`
writes it the way SolidWorks keeps it instead: one `.scprt` per part, one `.scasm` per assembly
that links its children, with SolidWorks' tree and names. An importer plugin can only hand
SolidCraft a single design, so this is a program of its own beside the plugin. It uses
`solidcraft-cli`, which comes with SolidCraft:

```powershell
cargo build --release --manifest-path plugin/Cargo.toml -p sw2sc-core
plugin/target/release/sw2sc-linked "My Assembly.SLDASM" "My Assembly (SolidCraft)"
```

The Python converter does the same, with the same options (no Rust build needed):

```powershell
python -m sw2sc linked "My Assembly.SLDASM" "My Assembly (SolidCraft)"
```

It searches for a part's tree more slowly, so `--part-time` leaves more parts as solids.

Then open the `.scasm` named after the assembly. Each part has its feature tree, with its
sketches, constraints and dimensions, rebuilt as opening a single part does and checked against
that part's own solid in the configuration placed; where it doesn't match, or takes longer than
`--part-time` seconds (default 300), the part comes in as its solid and the report says so.
`--solids` skips the trees, which is much faster.

* A part placed in several configurations (a screw's sizes) becomes a file per configuration,
  where the part file holds their solids.
* Hidden and suppressed components are hidden, mates become joints where every part stays
  where it is (`--no-joints` leaves them out).
* The assemblies' own linear and circular component patterns become SolidCraft component patterns,
  in the top assembly and in each subassembly. One that isn't found among the placements, or
  would move a part, stays single placements, with a note.
* The target folder must be new or empty, unless `--overwrite` is given.
* At the end the program opens the top assembly and compares every part's place and bodies with
  SolidWorks'. What it couldn't carry over is listed in `import-report.json` in the folder.
  Parts that are missing, couldn't be built, or may not be the configuration placed don't count
  as matching, and the exit code is then 2.

## Project files

* `VERSION` — current version (semantic versioning)
* `CHANGELOG.md` — what changed in each version
* `ISSUES.md` — bug and feature log, with IDs
* `logs/` — survey results for each version, run against the sample models

Sample models (`samples/`, `Solidworks Example Grabcad/`) belong to their authors and
are not committed.

## Thanks

- [cadkit-kernel](https://github.com/civilkit/cadkit-kernel) (MIT OR Apache-2.0), another clean-room SolidWorks reader, whose author pointed us to it and whose work guides parts of this one; findings it led to are credited in `docs/clean-room.md`.

## Licence and trademarks

MIT (see `LICENSE`).

SolidWorks is a trademark of Dassault Systèmes; Parasolid is a trademark of Siemens. They are
named here only to say which files this tool reads. This project is not affiliated with,
endorsed by or sponsored by either company, and contains none of their code: it reads the
files directly, from public specifications and from studying sample files (`docs/clean-room.md`).
