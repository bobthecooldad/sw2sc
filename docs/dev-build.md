# Testing the dev build

This is a test build. It can be wrong. Keep your SolidWorks files, and check a converted model
before you rely on it.

## Set up

1. Install SolidCraft 0.71.0. That is the version this build was checked with; newer versions
   have not been checked yet.
2. Download `sw2sc-dev.zip` from the
   [dev-build release](https://github.com/bobthecooldad/sw2sc/releases/tag/dev-build).
3. In SolidCraft: Preferences > Plugins > Install plugin..., choose `sw2sc-dev.zip`, and allow the
   memory it asks for and reading the folder of the file you open.

## What to try

- File > Open a `.sldprt`. It arrives either with its feature tree, or as a plain imported solid
  with an import report saying why.
- Where a tree arrives, compare it with the original, then change a few dimensions and watch what
  moves.
- File > Open a `.sldasm`, with its parts in the same folder.

## Known limits

- Many parts still arrive as plain imported solids, among them parts with sketch text.
- Large parts can take several minutes. The plugin stops searching after 300 s and gives the solid.
- A tree is delivered only after its shape is checked against the saved solid. In our own, separate
  check 2 of 21 delivered trees still differed very slightly.
- Some dimensions are missing, or do nothing when changed.
- Parts drawn in inches open in millimetres.
- Some assembly mates and pattern layouts are not converted; the import report lists them.

## Results with SolidCraft 0.71.0

On 23 parts that have rebuilt before: 21 arrive with their tree, 19 pass the separate shape check
and 14 the dimension check too. On 28 harder parts: 25, 23 and 6. These are selected parts, so
expect fewer trees on your own.

## Reporting

Open an [issue](https://github.com/bobthecooldad/sw2sc/issues) with the SolidCraft version, the
import report, how long it took, and whether you got a tree or a solid. Issues are public: attach a
file only if you may share it.

---

# Development build verification, 2026-12-21

The dev build includes the Priority 1 sketch and geometry recovery work,
Python/Rust alignment, assembly placement checks and stricter delivered-tree
verification. The reported up-to-next regression passed the actual SolidCraft
host delivery check with all 21 decoded sketch dimensions linked. Eight supplied
public parts passed the strict host audit. Further rebuild and feature-reading
work remains open. See the [roadmap](../ROADMAP.md) and
[working log](development-status.md) for scope and limitations.

Install `sw2sc-dev.zip` from the rolling dev build in SolidCraft under
Preferences, Plugins, Install plugin. This is a development build and may be
unstable. When reporting results, include the import report, elapsed time and
whether the feature tree was rebuilt or the imported solid was used.

## Combined feature work, 2026-12-21 (development only)

Adds the work on fillets, chamfers, holes, patterns, mirrors, drafts, 3D sketches, stored solids and
extrude placement. It has known faults and is for testing, not for general use.

Measured with the plugin in SolidCraft 0.69.1:

- On the same 21 parts, 21 arrive with their feature tree (18 in the build before), 18 match in
  shape and pictures (16) and 14 pass the dimension check too (12). No tree was lost. These are
  parts chosen because one of the builds can rebuild them: many others still arrive as solids.
- NIST CTC 01 2018 arrives with its tree and 67 of 69 sketch dimensions linked.
- NIST CTC 04 and FTC 08 2018 can now arrive with their tree and a matching shape, in 236 and 260 s
  on the test PC. The plugin stops at 300 s: on a slower machine CTC 04 ran out of time.
- Three of the 21 parts fail the shape check, one of them also in the build before.
- The earlier builds give only solids in SolidCraft 0.69; use this one or 8b95391 there.
- Python and Rust designs agree on the eight NIST 2018 parts that can be compared.

The rule for fillets that list their own faces first is now used only where it finds at least as many
edges as the older reading. Correction: an earlier version of this page said 70 changed fillets and
chamfers matched better and 1 worse. That check was wrong. With a corrected check, proven on 103
public parts, 62 of 617 selections are better than at `dfda6b0` and 20 score lower: 14 are full
rounds the check can't judge, one is right in the new reading, and 5, all in one part, are worse.
Ribs, Hole Wizard slots and cuts up to a round or slanted next face are now read.


## Earlier verification, 2026-12-19

The current Priority 1 work preserves open, straight split-tool chains in both
converters. Three transformed SolidCraft 0.68.0 checks produced the expected
split volumes. The full source rebuild remains blocked by an earlier sheet
operation. The dimension-recovery batch retained 16 of 22 reference matches,
with no observed losses and one timed-out pair. Five affected full-part checks
produced no new matches. See the [working log](development-status.md) for scope.

The latest public-fixture Python suite passed 299 pytest cases with eight skipped.
Unittest ran 248 cases with eight skipped.
The release Rust suite passed 155 tests. The rebuilt WASM package passed all eight
host cases. Each produced an editable tree and passed the metric and shape checks
against its reference. Seven passed two-way difference checks. One used exact face
comparison after one boolean difference was unavailable. The public sketch audit
retained 637 of 796 dimensions.

The earlier reader comparison agreed across 219 inputs. Seven decoded designs differed
in STEP entity sequences; the structure comparison excludes STEP text. Full geometry
equivalence of those differing STEP payloads remains open.

## SolidCraft verification CLI

Use the current stable SolidCraft release for rebuild measurements. Fetch its official GitHub
tag in the source checkout and use the corresponding official release CLI archive when available.
Verify the archive against the release checksums before extracting it. Keep the executable and
its accompanying files together. Set `SOLIDCRAFT_CLI` to the executable and `SOLIDCRAFT_SRC` to
the matching checkout when the defaults do not apply.

For a portable release, record `version`, `tag`, `commit`, `release_url` and `cli_sha256` in
`solidcraft-cli.release.json` next to the executable. The verifier checks the executable hash,
the checkout's clean state and the release tag's commit. It reports unverified installed copies
as stale. Portable releases under `SOLIDCRAFT_RELEASES` are also discovered automatically when
they use the `VERSION/extracted/solidcraft-cli-*/` directory structure. Record the CLI version
and checkout commit with each measurement.

Unset `SOLIDCRAFT_SRC` when running tests that create temporary checkouts so those tests can
discover their own checkout. Set it for rebuild measurements against the verified release.

The latest raw point-position batch added 14 matching dimensions in Python and
Rust across 356 readable public pairs. Python rose from 2,774 to 2,788 of 3,579
and Rust from 2,761 to 2,775. Neither lost or changed an existing assignment.
Two partial sketches became full in each implementation. Six closed sketch
extrusions matched their baseline shapes in SolidCraft 0.68.0, and one open
sketch solved with valid wires. Full-part equivalence remains unverified.

## Delivered part checks

Build the matching Rust examples and set `SOLIDCRAFT_CLI` to the verified
SolidCraft executable. Run
`python plugin/tools/compare_delivered.py --delivery delivered.sc source.SLDPRT`
against the document saved by the host. Set `SW2SC_AUDIT_EXAMPLES` if the example
executables are outside the default build directory. The check compares the
source tree, delivered feature types, profile boundaries and linked dimensions.
It also compares the delivered solid with the saved reference. An incomplete
timeline, missing dimension or unverified shape produces a nonzero exit code.
Review the per-input result before interpreting a host test as a full conversion.

## Assembly delivery checks

Run `python plugin/tools/compare_assembly.py source.SLDASM delivered.sc` against
an actual host-saved document. The audit compares the expanded component graph,
placements and hidden occurrence paths, and checks for delivered component
geometry. It reports decoded and delivered mate names separately. Matching
names do not establish joint behavior, and geometry presence does not establish
shape equivalence. Compare each component's solid against its source separately.
Python passed 395 tests with 29 skipped, and the Rust release library passed 201.

The preceding Priority 1 batch was checked with SolidCraft 0.68.0. Across 356 readable
public pairs, delivered sketch dimensions rose from 2,748 to 2,774 of 3,579 and
geometric constraints from 12,280 to 12,298. The dimension identity comparison
found no lost or changed existing assignments. The 22-part reference rebuild
comparison retained 16 matches with no observed gains or losses and one timed-out
pair. The full NIST set below remains historical.

Python passed 391 pytest cases with 29 skipped. The release Rust library suite
passed 198 tests and the debug integration suites passed 12. The release WASM
built, plugin validation reported no errors, and nine host cases passed.
Validation warned that the plugin requests 4,096 MiB and 10 trillion fuel,
above the host's default ceilings. The reader comparison found 341 matches,
21 differences, 30 shared rejections and one timeout. See the
[working log](development-status.md) for scope and remaining work.
The bounded design comparison also found 61 differences across 393 inputs,
with 30 shared rejections and five unverified inputs. Of the differences,
59 reproduced in both versions and two paired reruns timed out.

A native rebuild now passes the geometry gate after the
search tries the recorded non-origin hole placements. The candidate's volume and
area are within 0.1% of the reference, and both geometric differences pass the
same tolerance. The reader retains the earlier placement candidates.

The PR 17 integration passed 364 pytest cases with 29 skipped, 264 unittest cases with
29 skipped, and 194 release Rust tests. The release WASM built and nine host cases
passed. The paired 22-part regression retained 16 matches with zero losses. Across
393 public inputs, the feature comparison found 27 differences and 30 shared
rejections. The design comparison found 67 differences and 30 shared rejections.
STEP entity-sequence agreement alone does not establish geometric equivalence.
See the [working log](development-status.md) for the scope and remaining checks.

The NIST table below records an earlier full run. Its counts are historical until
the full set has been rerun with the current changes.

## What's new on dev since 0.17.3

- **More of the feature tree converts:** Draft, Move Face, Rib, Revolve, Body Move/Copy (translation) and Split (as Split Body).
- **SolidWorks 2012 files:** their feature trees now read (all five NIST CTC 2012 saves), including the 2012 parameter layout for Hole Wizard holes, fillets and chamfers.
- **Parallel checks:** `feature_check.py` and `rebuild_triage.py` now use `--jobs` (default 20), with regression tests for ordered, process-safe reports. Triage's default per-part budget is 300 seconds.
- **Kernel check:** the full NIST set was rerun on SolidCraft CLI 0.50.0. The wider fillet/chamfer reader subsequently moved two more parts from reader-blocked to rebuild attempts: 12 mismatches and 7 reader blockers, still 0 exact matches.
- **Sketches:** more sketch planes found (in our 4,000-part test set, 55 of 93 parts that had a sketch with no plane now have every plane, up from 8); curves and arc centres read from the sketch's curve records; sketches in pre-2010 files read.
- **Holes and chamfers:** Hole Wizard placement sketches recovered; hole placement planes taken from the hole itself; chamfers on hole rims.
- **Patterns:** linear patterns with a consecutive `FIX_n` spacing/count pair now read in Python and Rust, fully decoding two more public parts.
- **Mid-plane extrudes:** `moEndSpec_c` type 6 now becomes a symmetric total-distance extrude directly from the file, rather than a three-way direction search.
- **Straight curve patterns:** uniformly spaced patterns with a unique referenced one-line path now convert as linear patterns in Python and Rust. Two more parts are fully decoded, but both currently time out without a build, so they add no exact matches.
- **Fillet reliability:** only the file-selected edges are blended, without implicit tangent propagation. PartT8 matches again in Python and Rust, restoring the regression baseline to 21 of 22 with zero losses.
- **Large imported parts (issue #1):** STEP output about 14% smaller.
- **Credit:** parts of the rib, hole and sketch readers are ported from [cadkit-kernel](https://github.com/civilkit/cadkit-kernel) (MIT OR Apache-2.0, clean-room); see `THIRD_PARTY_NOTICES.md`.

Full detail: `CHANGELOG.md` **0.18.0** and `logs/working-log.md` on the dev branch.

## NIST test set: where each part is up to

A part counts as **converted** only when its editable feature tree rebuilds in SolidCraft and
matches the part's own solid (volume, area and bounding box within 0.1%, followed by geometric
evidence). Native checks use two-way boolean differences at the shape tolerance. The read-only
host compares face surfaces, areas and centres at the metric tolerance. This approximate check
cannot establish the same volume-difference bound. Expected sketch dimensions must also reach the delivered model; report
geometric matches and dimension retention separately. An imported-solid fallback is not counted as
conversion success.

Earlier full eight-job run: **0 of 19 converted; 12 of 19 fully decoded and attempted a rebuild;
7 of 19 still blocked by unread features or sketches.** Before this batch those figures were 0,
4 and 15 respectively.

| Part | Saved in | Tree | Current blocker |
|---|---|---|---|
| CTC 01 | SW 2012 | rebuilds, no match | no build to compare |
| CTC 02 | SW 2012 | partly read | a 3D sketch |
| CTC 03 | SW 2012 | rebuilds, no match | no build to compare |
| CTC 04 | SW 2012 | rebuilds, no match | no build to compare |
| CTC 05 | SW 2012 | rebuilds, no match | no build to compare |
| CTC 01 | SW 2018 | rebuilds, no match | 0.6% too much material in the latest run (a loop is an island, or a cut did not take) |
| CTC 02 | SW 2018 | partly read | a 3D sketch |
| CTC 03 | SW 2018 | rebuilds, no match | no build to compare |
| CTC 04 | SW 2018 | rebuilds, no match | no build to compare |
| CTC 05 | SW 2018 | rebuilds, no match | no build to compare |
| FTC 06 | SW 2015 | rebuilds, no match | no build to compare |
| FTC 06 | SW 2018 | rebuilds, no match | no build to compare |
| FTC 07 | SW 2018 | partly read | variable-radius fillets; sketch text |
| FTC 08 | SW 2015 | rebuilds, no match | no build to compare |
| FTC 08 | SW 2018 | rebuilds, no match | no build to compare |
| FTC 09 | SW 2015 | partly read | sketch text only |
| FTC 09 | SW 2018 | partly read | sketch text only |
| FTC 10 | SW 2018 | partly read | a 3D sketch only |
| FTC 11 | SW 2018 | partly read | sketch text only |

Sketch text still falls back to the saved solid. The readers can recover stored contour samples,
but their placement and curved segments are not yet verified for editable delivery.

## Full GrabCAD structural batch

All 356 parts in the example folder were checked with 12 workers and a 2 GiB per-process watchdog.
**29 exact feature-tree rebuilds (8.1%)**, 30 built without a match, 113 no-builds, 58 TBD,
117 without feature history, 8 unnumbered streams, no crashes and 1 error (a saved partition with no
`BODY` node). No process hit the memory limit. This is up from 26 exact matches (7.3%): three former
crash cases now rebuild exactly, no previous match was lost, and all 12 crashes are cleared.

The first combined pass used an outer 300-second process timeout, equal to the internal search budget,
so 98 parts could not return a final report. Retrying only those with a 600-second outer limit produced
82 no-builds and 16 built mismatches; the merged 356-part counts above are complete. The completed
JSONL is the next regression baseline.

## Additional private structural sample

A separate rotating 40-part batch from a private model folder was run locally on SolidCraft 0.50.0.
Only aggregate results are published: **6 exact feature-tree rebuilds (15%)**, 5 built without a
match, 10 no-builds, 6 TBD, 12 without feature history and 1 missing-geometry error. No match was
lost; there were no crashes or memory-limit events. The per-part report, filenames, paths and
geometry remain private. The full private scan is stopped and is not used as verification; focused
regression samples run without waiting for it.
