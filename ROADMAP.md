# Roadmap

sw2sc reads SolidWorks files without SolidWorks and rebuilds their **editable feature structure**
in SolidCraft. Success is a feature-tree rebuild whose volume, surface area and bounding box match
the saved solid within 0.1%, followed by geometric evidence (two-way differences natively, or exact
face geometry in the read-only host). Expected sketch dimensions must also survive into the delivered
model. An imported STEP solid is only a fallback and does **not** count; a geometric match with missing
dimensions is not a complete conversion. Report geometry and dimension retention separately.

This file is for choosing and allocating work. `ISSUES.md` holds diagnoses, `docs/clean-room.md`
holds format evidence, and [the working log](docs/development-status.md) holds shareable attempts
and measurements. Keep detailed local records in `logs/working-log.md` when available. Current
benchmark tables belong in `docs/dev-build.md`, not in this allocation queue.

Read `CONTRIBUTING.md` before starting: clean-room sources, privacy, Python/Rust parity, and the
required checks.

## Completed and verified scopes

The current integration also checks projected corners in both edit directions, remaps references
in through-point planes, and tries source-linked imported sketch anchors. Focused checks passed.
The full delivery regression for these changes is pending. General shell offsets and unsupported
import topology remain open.

| Work | Result |
|---|---|
| Circular bosses with large terminal rounds | A bounded rebuild candidate uses source-linked radial sections when the final round is taller than the boss and names every circular end edge. Full-shape and dimension checks remain required. |
| Assembly delivery audit | Compare the delivered component graph, occurrence transforms, visibility and geometry presence with the saved assembly tree. Check component shapes and joint behavior separately. The host uses source-local joint frames when it cannot verify face-driven motion. Reference-plane and other unsupported mates remain open under F-005. |
| Sketch record recovery | Both readers reconcile reciprocal arc centres when two unique segment records corroborate the exchange. Both writers can retain independently readable straight and circular sketches beside an unchanged imported body. Ambiguous frames and incomplete curves remain TBD. |
| B-028, F-038 | Two independent saved distances can corroborate raw point numbering for three circle centres at a right angle. A unique stored attachment and raw point record can identify a missing projected line for a point-line dimension. Other missing operands remain open. |
| [Issue #20](https://github.com/bobthecooldad/sw2sc/issues/20) | The supplied up-to-next case passed the SolidCraft host delivery audit with all 21 decoded sketch dimensions. The search uses elapsed clock seconds when available. Other reported inputs still need their own delivery checks. |
| Delivery regression audit | Before/after reports compare decoded and linked dimension identities for geometry-verified deliveries. Reports without those identities remain unverified. |
| F-034 | Explicit whole-body mirrors prefer the body target in both searches. A synthetic SolidCraft boolean comparison verified an asymmetric mirror. Unclassified combines remain TBD until their operation and operands can be identified. |
| B-028, F-038 | A missing axis with explicit direction and origin incidence can be resolved when multiple distances uniquely corroborate the raw point numbering. Three additional dimensions were linked in one checked sketch without moving its points. The full part remains incomplete. |
| B-020, F-038 | Python and Rust now both recover uniquely exchanged circle centres and equal-radius circle pairs. Two previously disagreeing reader and writer comparisons agree after aligning the guarded recovery steps. Ambiguous alternatives retain their original readings. |
| Delivered-tree audit | The audit checks the delivered timeline, source profile links and linked sketch dimensions. It requires two-way volume differences for verified results. Imported-only, incomplete and face-only results remain unverified. |
| Sketch dimension retention | Both searches try preserving dimensional constraints when geometric relations prevent a matching rebuild. Import reports identify decoded dimensions missing from the delivered tree. |
| Final placement check | Both converters check the placed design against the saved solid. When a Boolean comparison cannot complete, the host can use exact named face measurements. A measured difference above tolerance still rejects the rebuild. |
| Source relation checks | The dimension checker uses record numbering when every source relation supports it and the existing numbering contradicts a relation. Ambiguous readings retain the existing interpretation. |
| Surface checks | When a reference face cannot be meshed, the checker can compare a STEP round trip after verifying matching surfaces and 3D boundary curves. Both the complete surface comparison and the original reference pictures must still pass. Unsupported STEP representations remain unverified. |
| Embedded sketch images | Both readers retain the sketch's records across embedded bitmap annotations and preserve the next feature's association. |
| Conflicting profile flags | Both searches try bounded closed straight profiles and nested contour selections. The final shape check remains required. |
| Axis-closed revolutions | Both searches can close a unique open profile along a recorded construction axis. Ambiguous paths remain unresolved. |
| Spindle torus reference geometry | Both writers use an exact rational surface for tori that cross the axis. The saved solid remains the verification reference. |
| Sketch origin and circle records | Both writers attach corroborated external-origin coincidences to the fixed sketch origin. Unreferenced circle-radius records are omitted while points used by curves or constraints are retained. |
| Circular model-edge relations | Both writers retain a point's incidence on a missing model-edge circle when its raw point and recorded centre and rim agree. The circle is construction geometry and the recorded edge points remain fixed. |
| Cubic sketch splines | Both readers reconstruct checked interpolation-point records as explicit cubic splines. Shared endpoints are retained and unsupported record layouts remain reported. |
| Concentric sketch profiles | Both searches try isolated disks from concentric circles when the file has no saved contour selection. Mixed or ambiguous profiles retain the existing search. |
| Named extrusion ends | Both searches try bounded start and end offsets from parallel faces of the rebuilt prefix. Explicitly referenced source faces are preferred and the final shape must pass verification. |
| Temporary bounding-box overshoot | Both searches allow a corroborated prefix box to extend past the final box when a later feature may trim it. Final shape verification remains required. |
| Recorded sketch frames | Both searches prefer a directly recorded sketch face for a named extrusion end when the first blind extrusion corroborates the plane. Alternative frames remain available. |
| Arc records and sketch orientation | Both readers reconcile uniquely matched arc centres with segment records. Both searches retain complementary arc sweeps and half-turned face frames as candidates, subject to the final shape check. |
| Face comparison | Both verifiers compare plane normals and cylinder and torus axes in either orientation, using a dimensionless tolerance. Cone axes and face positions remain significant. |
| Legacy assembly mates | Both readers recover unambiguous planar and concentric cylindrical mates from saved topology and uniquely verified component paths. Ambiguous and unsupported references remain in the report. |
| Shape verification | Both converters apply the tighter directed-difference and volume checks from [PR #18](https://github.com/bobthecooldad/sw2sc/pull/18). Face-only inspection remains approximate and needs further evidence. |
| [Issue #5](https://github.com/bobthecooldad/sw2sc/issues/5) | Point, plane and offset end references rebuild in the checked point, plane and offset layouts. |
| [Issue #6](https://github.com/bobthecooldad/sw2sc/issues/6) and [#12](https://github.com/bobthecooldad/sw2sc/issues/12) | Opposing blind depths rebuild in the checked unequal and equal cases. |
| [Issue #7](https://github.com/bobthecooldad/sw2sc/issues/7) | The supplied up-to-next cut rebuilds with a parallel end face. |
| [Issue #8](https://github.com/bobthecooldad/sw2sc/issues/8) | The supplied thin cut rebuilds from its saved thickness. |
| Closed-profile recovery | Both readers recover a closed sketch when its recorded arc centre and point-handle centre have distinct IDs at the same position. A checked prefix now builds its first extrusion. |
| F-039 | Older segment endpoints and construction centrelines are resolved in Python and Rust. Released in 0.19.0. |
| F-014 | Body and face colours survive verified single-body feature rebuilds. Released in 0.19.1. |
| F-006, B-021, B-030 | A checked later-format layout rebuilds as an editable tree in Python, native Rust and the WASM host. Both geometry differences and exact face comparison pass. Reference-edge ranking and recorded hole placements guide ambiguous searches. |
| B-028, F-038 | Older point and line dimension references now use their saved measures. The public audit recovered 33 point and 14 line dimensions without losing a previously delivered dimension. Unique circle recovery agrees across Python and Rust. |
| F-038 | Two independently dimensioned symmetric pairs now corroborate a missing construction reference in both readers. A checked sketch retains the recovered dimensions, and its first extrusion passes two-way geometry comparison against the previous build. |
| F-006, F-036 | Straight 3D sketch segments are written when two recorded endpoints agree with a non-construction segment. General 3D curves and path references remain open. |
| F-006, F-036 | 3D sketch points, lines, reference planes and confirmed dimensions are read in both languages. Hole placements on 3D sketches match the saved faces and follow their dimensions. |
| F-036 | A damaged 3D point record leaves its named lines unresolved while independently corroborated straight segments remain available. The sketch stays partial. |
| F-046 | Bounded planar draft candidates match checked prefixes. Move Face records retain distinct source faces. Face-frame projection recovers a degenerate sketch frame. A complete match for the remaining Move Face case is unverified. |
| F-032 | The checked variable-fillet layouts retain selected face pairs and named radii in both readers. The association of radii with edge ends remains open. |
| B-028, F-038 | The readers retain offsets for uniquely paired open paths with straight end caps and dimensioned source curves. Ambiguous paths remain unresolved. |
| B-028, F-038 | Completed directed-angle matching and unique parallel offset validation. Four dimensions were recovered in two public sketches, with their recorded points unchanged. |
| Reader and writer integration | Repeated Rust dimension handles restore the original curve mapping. Python reader and writer imports work in either order. |
| F-056 | Python now reads and writes supported sheet features, blends, assembly joints and patterns, and checks bounded search candidates. Remaining differences are tracked below. |
| F-056 | Python now handles the same undimensioned through-cut record as Rust. The saved default length is ignored for this record layout, and named depths remain intact. |
| F-056 | Python now distinguishes a sheet cut's thickness reference from a thin extrusion, matching Rust's prior-sheet check. |
| F-038 | Attached sketch lines reuse existing edges in either direction. Independent line pairs are checked against their own saved distances, including distances to resolved lines. Synthetic tests cover ambiguous and contradictory references. |
| F-038, B-028 | Legacy dimension references to saved curve records are validated in both readers. In the paired public census, delivered dimensions rose from 2,748 to 2,774 of 3,579 and geometric constraints from 12,280 to 12,297. No sketch lost a delivered count. |
| B-028, F-038 | Corroborated raw point-record order recovered 14 further dimensions in the paired public census, with no lost or changed existing assignments. Raw-derived pairs of arc endpoints remain unresolved. |
| F-036, F-047 | Both readers retain valid column-oriented face frames and reject truncated plane references. Two checked sketches gained reference-edge alignment. Full-part matches did not increase in the 11-part bounded comparison. |
| F-032, F-044 | Scoped variable-fillet dimensions to their own feature and added bounded coplanar joined-pad edge candidates from the rebuilt prefix. A synthetic SolidCraft rebuild verified the retained-face case. |
| F-034 | Both readers resolve checked split-profile references and retain supported face references. The search uses an unambiguous plane on the rebuilt prefix. Explicit open chains of straight sketch lines are written together. General face, surface and other multi-curve tools remain open. |
| F-034 | Straight, uniformly spaced curve patterns require an explicit profile reference. Both writers retain a sole full-circle sweep path. The synthetic circular sweep rebuilds in SolidCraft. Both readers reject mixed spline tools for straight paths and splits. |
| F-034 | Both writers try a helical sweep when the named circular section and path records agree with the saved height, pitch and turn count. Synthetic comparisons passed. Full-source matches remain unverified. |
| F-036, F-047 | Complete face-plane transforms confirm their column axes through the stored normal and inverse translation. Both readers prefer this frame while keeping earlier candidates. |
| F-032, F-044 | A later joined pad can retain an earlier cap name. Both writers offer a bounded cap alias for a single convex straight profile and a straight rebuilt edge contained in the cap. |
| B-019 | Both readers correct a drifted feature class when unique, independently introduced classes establish the owners of both types. The checked Thicken operation remains unresolved. |
| F-006 | Both readers retain a corroborated untyped extrusion as a TBD with its source ID. Later face references can be read without guessing the operation. Typed and class-backed extrusions remain supported. |
| F-036, F-047 | A named plane with matching axes and an independently confirmed inverse translation is preferred. Six checked sketch placements moved to the corroborated origin. |
| F-032, F-044 | Straight rebuilt edges can be associated with a later joined pad when they overlap its bounded planar side or convex cap. A synthetic fillet passed two-way shape comparison. |
| F-034 | A unique named curved face on a rebuilt single body can be used as a split tool. Synthetic cylindrical splits passed SolidCraft checks at two sizes. |
| F-034 | A single decoded arc or circle can be searched as a split tool. Straight pattern paths use the sole nonconstruction line and reject additional active curves. Synthetic splits passed SolidCraft checks. |
| F-006, F-036 | Corroborated point IDs recover spatial line construction flags when they identify more complete line handles than record positions. Ten additional lines were verified in the bounded public scan. |
| F-032, F-044, F-045 | Source endpoint-face references can rank segments of a split edge when its rebuilt face pair alone is ambiguous. Synthetic fillet and chamfer shapes passed two-way comparison. |

| F-032, F-044, F-045 | Distinct rebuilt edges rank ahead of collapsed selections. The bounded host case retained its complete editable tree and matched the baseline shape. |

The checked issue layouts and opposing-depth cases passed the native and plugin
host geometry checks. These results cover the verified layouts. Angled or curved end faces
and unequal two-sided thin walls remain open under F-035.
The completed scopes above are recorded individually. Broader issues with remaining cases
stay in the work allocation tables until those cases are verified.

## In verification

Straight-line region unions are available as bounded search alternatives in both
writers. They retain original dimension targets and require the full-shape gate.
The existing search can exhaust its budget before reaching them. Automatic host
delivery for the investigated layout remains unverified.

Both searches can retry another recorded frame for an unused extrude profile.
The guard preserves profiles already used by the built prefix, and a synthetic
SolidCraft comparison verifies the recovered cut. Full-part gains remain open.
Both readers also retain explicitly grouped fillet edge selections as bounded
fallbacks. The checked public designs remained unchanged, with no complete
rebuild gained in that comparison. Face-only fillets still need a verified radius.

For a bounded set of crossing circle and straight-line contours, both searches
can prioritize a unique circular profile supported by reference edges. The
original alternatives and final shape gate remain in place. A checked prefix
matches the reference, while the full part still requires further recovery.

## Allocate work without duplicating it

Add a row here before starting a task. Keep the scope narrow enough for someone else to work on a
different row without editing the same feature region.

The latest local reviews have completed. No assignments are currently active.

- **TBD** means available to claim. **In progress** requires an owner/branch and a current scope.
- **Queued** work has an owner and awaits its turn.
- Do not start work in another row's active scope. Split broad issues by record layout or operation.
- Move a row out of the active table when its work is integrated. Leave the remaining work as TBD.
- Record unsuccessful experiments in the working log so nobody repeats them. An interrupted or
  crashed worker is not an active claim unless someone resumes it.

## Targets from open issues

As of 2026-12-25. Bench results are reported and ticked in issue #4.

| Issue | Item | Whose fault | State |
|---|---|---|---|
| [#20](https://github.com/bobthecooldad/sw2sc/issues/20) | Old-file fillets and chamfers: sizes read, edges not (face words given by number) | Ours | TBD |
| [#20](https://github.com/bobthecooldad/sw2sc/issues/20) | Rib draft not decoded | Ours | Read, not proven on a real part |
| [#20](https://github.com/bobthecooldad/sw2sc/issues/20) | Face fillets (between two faces, no edge picked) not read | Ours | TBD |
| [#20](https://github.com/bobthecooldad/sw2sc/issues/20) | Keep the editable tree with a refused fillet suppressed and named in the report | Ours (request) | TBD |
| [#20](https://github.com/bobthecooldad/sw2sc/issues/20) | Fillet corner where a convex and a concave round leave a vertex along one tangent is refused | SolidCraft; not covered by tangency-labs 39487 or 39488 | Waits on SolidCraft |
| [#4](https://github.com/bobthecooldad/sw2sc/issues/4) | Extrudes: T09 original file (T09v2 passes) | Unknown | Not verified |
| [#4](https://github.com/bobthecooldad/sw2sc/issues/4) | Thin boss, revolve, revolved cut: T10, T12, T13 | Unknown | Not yet tested |
| [#4](https://github.com/bobthecooldad/sw2sc/issues/4) | Fillets and chamfers: T14 to T19 (T16 variable is F-032) | Unknown | Not yet tested |
| [#4](https://github.com/bobthecooldad/sw2sc/issues/4) | Hole Wizard: T20 to T22 | Unknown | Not yet tested |
| [#4](https://github.com/bobthecooldad/sw2sc/issues/4) | Patterns and mirror: T23 to T26 (T25 is F-034) | Unknown | Not yet tested |
| [#4](https://github.com/bobthecooldad/sw2sc/issues/4) | Shell, rib, draft: T27 to T29 (F-046) | Unknown | Not yet tested |
| [#4](https://github.com/bobthecooldad/sw2sc/issues/4) | Sweeps, loft, 3D sketch: T30 to T32 (F-006) | Unknown | Not yet tested |
| [#4](https://github.com/bobthecooldad/sw2sc/issues/4) | Sheet metal: T33 | Unknown | Not yet tested |
| [#4](https://github.com/bobthecooldad/sw2sc/issues/4) | Sketch relations, angles, construction geometry: T34 to T36 | Unknown | Not yet tested |

## Active claim — random-set conversion failures

Branch `codex/full-integration-20261228`: investigate the random 200 set, including editable trees that fail shape or meaningful dimension checks and solid-only fallbacks. Verify generic fixes against shape and dimensions. Keep source evidence and synthetic controls for each change. Do not push unverified work.
## Priority 1: shared readers that unlock whole groups

These tasks normally change `sw2sc/features.py`, the corresponding modules under
`plugin/sw2sc-core/src/features/`, and existing tests. Read the records before adding search branches.

| Issues | Work still to do | Status |
|---|---|---|
| F-032 | Both readers retain ordered radius and centre controls for selected faces. Associate controls with rebuilt edge orientation and establish the source transition law before verifying variable-fillet geometry. | TBD |
| F-032, F-044, F-045 | Remaining constant-radius fillet and chamfer selections, merged faces and full-round fillets. Bounded coplanar joined-pad sides and convex caps use positive straight-edge overlap. Distinct rebuilt edges rank ahead of collapsed selections. Distinguish unread selections from kernel-rejected fillet surfaces. | TBD |
| F-049 | A stored construction segment is recovered when its numbering, direction and point incidence agree. Missing segments still need independent identity evidence. Coincident existing lines can give the same incidence and direction. | TBD |
| F-038 | Two independently dimensioned symmetric pairs establish a construction midline in the checked case. Other missing handles still require record evidence. | TBD |
| B-028, F-038 | Investigate remaining ambiguous dimension references and sketch offsets. Angular dimensions now handle both line orders and the reversed ray. Offset partners require parallel, uniquely matched lines. The paired public audit delivered 2,788 of 3,579 decoded dimensions, up from 2,748. Geometric constraints rose from 12,280 to 12,298. Other reference cases remain open. | TBD |
| F-006, F-036 | General 3D sketches (`mo3DProfileFeature_c`): Point handles provide candidate arc centres and endpoints. Both adjoining lines corroborate three candidate arcs in a checked sketch. Arc records name their centres. The drawn direction, splines, whole-sketch sweep references and the relations of free sketches remain unverified. | TBD |
| B-019, B-020 | Investigate remaining class-tag drift and ambiguous arc centres in older records. The bounded class-owner correction is verified. Checked reference edges support the original centre in seven cases and leave one ambiguous. Segment endpoint numbering and construction centrelines are verified under F-039. | TBD |
| F-036, F-047 | Both readers recover named planes when class numbering drifts, use corroborated absolute-plane origins and prefer complete face frames confirmed by their normal and inverse translation. Named origins confirmed by inverse transforms are preferred. External and derived sketch planes, sketch blocks, missing arc endpoints and centre selection remain to be verified. | TBD |
| F-034 | Straight, uniformly spaced one-line paths are done. Three no-spacing, two-instance records have a unique recorded straight path frame. Their seed selections and complete rebuilds remain unverified. Curved paths remain open. | TBD |
| F-034 | Split tools stored as face/surface references. Checked profile and face-reference layouts are retained. Explicit open straight-line chains are written together and verified synthetically. A unique curved face on a single rebuilt body is supported. Ambiguous face planes, other multi-curve tools and surface references remain unresolved. The full prefix of the checked multi-line example is blocked by an earlier sheet operation. | TBD |
| F-034 and related classes | Other mirrors/patterns, sweeps, helical threads, combine/cavity, surfaces and sheet metal, in blocker-count order. Sheet metal is a large separate effort, not a quick reader fix. | TBD |

An additional ten-part host survey found unresolved sketch planes, fillets and surface
references. Three readable trees still fell back after rebuild search. Use the first failed feature
and a reference-shape comparison to investigate these cases. Imported geometry and source
histories without editable features remain separate outcomes.

Both readers retain stored sketch text contours in the layouts described in
[the clean-room notes](docs/clean-room.md#sketch-lettering). Source placement, curves between
samples and path references still need verification before the converter can deliver editable text.
The placement gate accepts a frame only when all stored endpoints match the saved solid and there is
exactly one distinct matching placement. Both converters promote such sketches and retain the saved
samples as frozen text-linked lines. Full part shape and dimension checks still block acceptance.

## Priority 2: rebuild search and deterministic diagnosis

These tasks primarily involve `sw2sc/verify.py`, `plugin/sw2sc-core/src/search.rs`, fillet selection
code and `tools/rebuild_triage.py`. Preserve every previously matching regression part.

| Issues | Work still to do | Status |
|---|---|---|
| F-006 | Equal and unequal opposing blind boss depths are supported by checked native and WASM builds. Check depth echoes across other layouts and end conditions. | TBD |
| F-035 | Surface and offset end references and angled ends remain open. Checked plane references resolve, while a single-face reference still needs a verified mapping to the rebuilt prefix. Subtype meaning and full-solid checks remain open. | TBD |
| F-006 | A fully decoded layout times out. Profile the search and prune impossible prefixes. | TBD |
| F-006, F-035 | A fully decoded layout misses all evaluated builds. Recheck after end-condition work, then compare holes and cuts against the saved solid. | TBD |
| F-006 | General no-build cases: use `FACE_ID_2001`, mismatch signatures and prefix pruning for reproducible diagnoses. Some decoded fillet cases time out before a complete candidate and need prefix profiling. | TBD |
| B-030 | Native-matching revolved geometry rejected by the read-only host's face comparison. Obtain exact non-analytic surface evidence or host support; do not relax the threshold. | TBD |

## Priority 3: operations and kernel-bound geometry

| Issues | Work still to do | Status |
|---|---|---|
| F-046 | Planar draft candidates match checked prefixes. Move Face excludes the direction line's wrapper from selected faces and tries bounded orthogonal translations. A complete match remains unverified. Direction references, inherited face mappings and curved drafts remain open. | TBD |
| F-034 | Rigid body moves are written. Both readers skip non-finite candidates and prefer a transform after a possible frame. The checked transforms remain unchanged. Decode the remaining face selections before writing them. | TBD |
| B-007, B-009, B-010, B-012, B-013 | Thread-like windings, self-intersecting tori, trimmed cones and unsupported blends: make small public reproductions and establish upstream evidence. | TBD |

Do not patch around a SolidCraft kernel rejection with invented geometry. Use the open-source target
as the checker and prepare an upstream reproduction where the evidence points to its kernel.

## Later: assemblies, configurations and product completion

Core part conversion comes first.

| Issues | Work still to do | Status |
|---|---|---|
| F-005 | Both converters handle assembly components, placements and supported joints. Reference-plane mate sides and other layouts need further verification. | TBD |
| F-056 | Continue Python and Rust parity for sheet features, pattern selection, rebuild search and assembly joints. Reference-based candidate ranking, tab translation, rounded-edge setbacks and some solid-copy fallbacks remain open. Investigate differing STEP shell edge topology and SolidCraft measurement failures before claiming geometric equivalence. | TBD |
| F-007, F-013 | Configurations and geometry beyond the first configuration. | TBD |
| F-012 | Consistent SolidWorks Y-up to SolidCraft Z-up conversion across geometry and placements. | TBD |
| F-010, F-022, B-016 | Virtual components, linked-subassembly visibility and component visibility. | TBD |
| F-009 | Component appearances, distinct from Parasolid body/face colours (F-014). | TBD |
| F-017, F-018, F-024 and related issues | Upstream contributions, vault/release workflow and Windows packaging. Follow upstream PDM decisions rather than creating a competing server model. | TBD |

## Choosing between tasks

**B-028 / F-038 dimension retention is the current priority over new TBD feature classes.** Use the
full dimension census to choose shared record/reference fixes; do not substitute geometry-only success.

1. Prefer shared, evidence-backed reader fixes over rare one-off geometry cases.
2. Use `tools/feature_blockers.py` after a batch to re-rank the queue; counts change as readers improve.
3. Keep imported-geometry and feature-tree benchmarks separate.
4. Work in small verified batches. Python and Rust change together.
5. A local model may summarize sanitized reports or review a bounded diff, but it is not format
   evidence and never decides parity or acceptance.

## Delivery regression coverage

- Compare strict delivered-tree and two-way shape results across revisions.
  Preserve separate counts for complete editable trees, incomplete dimensions,
  imported solids and unverified checks.
- Exercise host clock units and cancellation, symmetric blind depths and
  up-to-next end references. A single blocked host evaluation still requires
  interruption support from the host.

## Gate for every task

1. Add a failing regression test first and watch it fail for the intended reason.
2. Implement the change in both Python and Rust.
3. Pass `python -m unittest discover -s tests` and `cargo test --release -p sw2sc-core`.
4. Build release examples and run `compare_features.py` and `compare_designs.py`: zero new differences.
5. Run the rebuild regression with a before baseline: zero previously matching parts lost.
6. Run affected NIST parts, then all 19 before a dev push. Publish exact measured counts, never
   estimates from partial runs. Private checks publish only aggregate outcomes.
7. Update [the working log](docs/development-status.md), `CHANGELOG.md`, `ISSUES.md` and `docs/dev-build.md` as applicable.
   Update this file only when work becomes available, active, blocked or integrated.
8. Run `python tools/publish.py check`. Private names, paths and geometry stay out of every commit.

## Dev release gate

Push only when a useful batch is complete and the regression gates pass with no new losses. The
release report leads with exact feature-tree matches, then decoded/rebuild counts and remaining
blockers. Imported-solid figures are diagnostics only. Use sanitized diffs and never force-push or
publish branches containing private history.
