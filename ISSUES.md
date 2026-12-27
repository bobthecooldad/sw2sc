# Issue log

Bugs and features, tracked here and closed by version. IDs are never reused.
Statuses are `open`, `fixed in x.y.z`, and `closed (not a bug)`. Partial implementations remain open and their notes describe the remaining work.

## Priority order

Work is ordered by dependency and expected model impact. No item may be closed by guessing,
weakening validation, or hiding missing dimensions. Every change needs a raw-record rule, synthetic
Python/Rust regressions, matched A/B evidence with no previously delivered dimension or relation
lost, and native verification against the current SolidCraft CLI.

1. **Sketch completeness first:** sketch planes, one-ended lines, arc centres, older segment
   numbering and arcs read as circles. These block extrudes, revolves, constraints and dimensions.
2. **Extrude fundamentals:** profile selection and through-all/up-to-next/up-to-face/offset end
   conditions. Most editable parts depend on these before later features can be verified.
3. **Common finishing features:** remaining Hole Wizard, fillet/chamfer and shell records, because
   they are frequent and already partly supported.
4. **Mirrors and patterns:** mirror plane/feature selection, curved or unspaced patterns and
   independent copies. High impact, but they depend on reliable sketches and extrudes first.
5. **Revolve/sweep/rib/draft/split:** older centrelines, sweep profile/path, rib evidence, draft
   faces and split tools.
6. **Advanced body operations:** combine, move/copy, threads, sheet metal, dome and scale.
7. **Host and round-trip fidelity:** SolidCraft import/export face evidence, linked subassembly
   components, colours and configuration handling.

Dimensions and constraints remain acceptance criteria across feature classes. B-028 tracks
unresolved dimensions and F-049 tracks relation retention. Verify changes across the regression
set and preserve previously matched models.

## Features

| ID | Title | Status | Notes |
|---|---|---|---|
| F-001 | Assembly structure migration | fixed in 0.1.0 | Nested tree, placements, hidden/suppressed |
| F-002 | Custom properties → component metadata | fixed in 0.1.0 | Both containers |
| F-003 | Feature tree recorded in metadata | fixed in 0.1.0 | Names, types, sketch use, dimensions |
| F-004 | Geometry: read the embedded Parasolid data, write STEP into an Import feature | fixed in 0.2.0 | Open-body cases tracked as B-007 to B-010 |
| F-005 | Mates → SolidCraft joints | open | Both converters decode and check supported mates as joints. Reference-plane sides and other layouts remain unresolved. |
| F-006 | Bring the full feature tree across, read from the file (sketches, extrudes, cuts, revolves, fillets, holes, mirrors…) | open | Rebuilds require a complete decoded tree and comparison with the saved solid. Unresolved features and incomplete sketches remain open. Remaining geometric and search limits are tracked in the roadmap. |
| F-007 | Configurations → SolidCraft configurations | open | Only names are kept now |
| F-008 | Use a STEP file next to a part as its geometry when one exists | open | Stopgap before F-004; few samples have per-part STEP |
| F-009 | Appearance/colour per component | open |  |
| F-010 | Virtual components (stored inside the assembly) | open | Placed and named, but their own properties and features are not read |
| F-011 | Open the output in SolidCraft automatically to confirm it loads | open | `tools/check_steps.py` opens STEP files for checks. Automatic opening and confirmation in `survey` remain to be implemented. |
| F-012 | Stand models up: SolidWorks is Y-up, SolidCraft Z-up | open | Models come in lying on their side. Needs one rotation applied consistently to placements and geometry |
| F-013 | Only the first configuration's geometry is converted | open | `sw2sc-linked` takes the configuration placed; opening a part or an assembly as one design still takes the first |
| F-014 | Body and face colours from Parasolid attributes | fixed in 0.19.1 | Body and face colours are read from Parasolid attributes and retained when a feature tree rebuilds as one body. Multi-body colour retention remains outside this verified scope. |
| F-015 | GUI with folder selection: pick a folder, convert everything in it | fixed in 0.6.0 | `Vault.cmd` or `python -m sw2sc gui`: a local window in the browser with folder pickers, import progress and a vault browser (search, details, contains, where-used, import history) |
| F-016 | Vault import into SolidCraft linked designs (PDM-style) | fixed in 0.4.0 | `sw2sc vault import`: mirrored tree, one design per file, assemblies linked to part designs, `vault.json` index, Git history, incremental re-import, `where-used` and `bom`. See `docs/vault.md` |
| F-017 | Contribute upstream instead of a competing importer | open | Requested 2026-11-12. SolidCraft PR 11545 (open, owner intends to merge) already adds `.sldprt` import through the cadmpeg library, and the owner closed a large vendored reader (PR 5821). SolidCraft code must be Rust. Route: format findings and fixes to cadmpeg (needs DCO sign-off and its provenance declaration), then a small SolidCraft PR for `.sldasm` assemblies (issues 3419, 11805) once 11545 lands |
| F-018 | PDM inside SolidCraft with import built in | open | Requested 2026-11-12: local vault, revisions, where-used/BOM, check-out and workflow. Upstream state: a full PDM server (PRs 3711, 3003) was closed; issue 2869 sets the direction as no vault, locks or server, with designs as text on jj/Git and branch-and-merge; versioning PRs 5647, 7602 and 9392 are on hold until the maintainers decide the "Cloud, sync and collaboration" milestone. BOM (`assembly.bom`) and linked designs already exist upstream. F-016 builds the import side in that direction |
| F-019 | Link subassemblies as their own designs | fixed in 0.5.0 | Each subassembly links to its own design, as SolidCraft's Insert Design does: one linked component, its bodies placed by a STEP assembly of its parts. Assemblies import bottom-up |
| F-020 | Release states and approvals in the vault | fixed in 0.7.0 | In Work / In Review / Released with revisions, rules, history, a Git commit per change and a Git tag per release. Kept local to the vault: SolidCraft upstream still has to decide its versioning direction |
| F-021 | Convert other CAD formats in the vault | open | Only SolidWorks is converted; STEP and others are copied as they are |
| F-022 | Keep a linked subassembly's parts as components in SolidCraft | open | Today SolidCraft shows a linked subassembly as one part: its parts aren't in the Browser or the SolidCraft bill of materials on their own (the vault's `bom` and `where-used` still are). Upstream PR 14860 adds this; once it lands, write links in its form |
| F-023 | Open a design in SolidCraft from the vault window | fixed in 0.10.0 | Open in SolidCraft for the selected design, and Open for any release (pulled out to a temporary copy first). Uses the newest SolidCraft found; the `solidcraft` setting overrides |
| F-024 | Package the window as a Windows app (no Python needed) | open | Today it needs Python 3.9+ |
| F-025 | More than one approver, or approver roles | fixed in 0.9.0 | `roles.json`: admins change the roles, approvers release and reject, optional four-eyes rule. Identity is the logged-in account. A guard against mistakes, not security: anyone who can write the vault's files can edit them (Git shows it) |
| F-026 | Release a whole assembly in one step | fixed in 0.8.0 | Release (or submit) an assembly with everything it contains: preview first, parts before the assemblies that use them, all or nothing, one Git commit, a tag per release |
| F-027 | Stronger approvals: signed releases | open | Sign release commits and tags (Git can use GPG or SSH keys) so an approval can be checked later. Needs a key per approver |
| F-028 | Approvals in a team vault on a server | open | Real access control needs the vault behind a server with logins (for example a Git host's protected tags). Out of scope for a local vault |
| F-029 | Open a second design in the SolidCraft window that is already open | fixed in 0.11.0 | Each Open starts a new SolidCraft window. The app's control channel (`doc.open`) could pass it to a running one |
| F-030 | Keep the SolidCraft build up to date | open | Check the installed SolidCraft CLI against the checkout before rebuild measurements. Version and build-time checks warn about a stale executable as described in B-022. |
| F-031 | Folders in the vault | fixed in 0.12.0 | Sorting only (`folders.json`); files are not moved |
| F-032 | Fillets and chamfers from the file | open | Constant-radius selections are read for supported edge groups. Variable fillets retain selected face pairs, named radii and repeated points. Radius-to-end association and native geometry verification remain open. |
| F-033 | Revolves and revolved cuts | open | Revolves and revolved cuts are written at their tree position. Older files with unread centrelines remain limited by F-039. |
| F-034 | Hole Wizard, mirrors, patterns, sweeps, threads, combine, move/copy, sheet metal | open | Supported layouts include body Move/Copy rotations, linear patterns, and straight uniformly spaced curve patterns with a unique path. Remaining operations must be decoded from feature records. The saved solid is used for import and validation. See F-043 for holes and F-051 for sheet metal. |
| F-035 | Extrudes up to a face or through all | open | Python and Rust read mid-plane and through-all both ways. Point, parallel plane and offset references and planar up-to-next cuts rebuild the public cases in issues #5 and #7. Thin-cut thickness is verified for issue #8. Angled or curved end faces, other reference layouts and unequal two-sided walls remain open. |
| F-036 | Sketches whose plane isn't found, lines with one end, arcs without a centre | open | Named plane records and bounded 3D sketch line handles are read where their structure agrees. A damaged point leaves its named lines unresolved while independent segments remain available. Other spatial curves, derived planes and incomplete handles remain open. |
| F-037 | Arc direction from the file | open | Arcs are drawn by tangent continuity or the short way round; the file's start/end order isn't decoded |
| F-038 | Sketch dimensions and relations | open | Distances, radii, diameters, offsets, angles and supported relations are written when references validate. Angles account for line order and reversed rays. Offset partners must be parallel and unique. A unique shifted point-to-line reference and independently corroborated construction midline can be recovered. Capped open offsets require uniquely paired paths and a dimensioned source. Ambiguous references remain unwritten. |
| F-039 | Segment records' numbering in older files | fixed in 0.19.0 | Older segment endpoints are resolved through point-record positions. Lines are matched by endpoints and construction centrelines are retained in Python and Rust. |
| F-040 | Offsets as SolidCraft offsets | fixed in 0.15.1 | User request: one offset, not a dimension per line. Made by solidcraft-cli (`sketch.offset`), side tried both ways |
| F-041 | Features the record numbering misses | open | Feature names can be recovered from KeyWords. Some class tags still drift between layouts; B-019 tracks the numbering issue. |
| F-042 | ~~SolidCraft fillet limit~~: not SolidCraft's | closed (not a bug) | The idler arms' R1 fillet failed because sw2sc drew an outline arc bulging the wrong way (centre (0, 4.53) instead of its mirror (0, -0.53)), leaving a 0.1 mm wall beside the hole; SolidCraft was right to refuse it. See B-020 |
| F-043 | Hole Wizard holes | open | Countersink, counterbore and drilled holes are supported in verified layouts, including SolidWorks 2012 parameter records. Localized parameter names and remaining placement layouts need work. |
| F-044 | Faces SolidWorks merged (a later boss's coplanar side kept the earlier face's name) | open | spring_base_v1's Fillet1 |
| F-045 | Full round fillets (no radius) | open | SolidCraft's fillet has no full round; two rounds of half the face's width would make the shape where the kernel allows it. Key Way's Fillet2 |
| F-046 | Draft | open | Planar draft candidates have matching checked prefixes. Move Face excludes the direction line's wrapper from selected faces and tries orthogonal planar translations. The complete solid has no verified match; direction references, curved drafts and inherited face mappings remain open. |

| F-047 | Arcs read as circles (one handle point each) | open | Some one-ended arcs and circles remain ambiguous. Region and chain records do not always supply the missing point or a unique curve type. Investigate record evidence and tangency before choosing a reading. |
| F-048 | Vault window on macOS and Linux | open | macOS and Linux folder dialogs, file-manager actions and SolidCraft launch paths were added in 0.19.0. Native desktop verification remains open. |
| F-049 | Sketch constraint (relation) transfer | open | Sketch relations are transferred when their saved operands and geometric checks agree. Multiple valid readings and operands missing from readable records remain unwritten. See B-032 for the validated fallback rules. |
| F-050 | Rebuild search speed | open | Python and Rust cache repeated evaluations and face lists. Remaining timeouts need search-space pruning or better candidate ordering. Keep the conversion harness timeout above the search budget. |
| F-051 | Sheet metal features not converted yet | in progress | Closed corner (`moCornerFeat_c`), fold / unfold, 3D bends. Hole Wizard slots are cut as slot outlines round their centre lines, or of the length in the Hole Wizard data centred on each placement point (Rust). Convert to sheet metal is converted (Rust), an edge flange on a converted sheet too (its edge found in the rebuild) |
| F-052 | Unfold / fold rebuilds | open | Read and written as SolidCraft's unfold and refold; none of 12 parts rebuilds yet (sketches on the flat; SolidCraft unfolds every bend) |
| F-053 | More of the package's metadata | open | Taken over: custom and first-configuration properties, material, core properties. Not yet: other configurations' properties, the cut list, the preview image, appearances per face |
| F-054 | Thicken a surface by a thickness | open | `moThicken_c` with a thickness in KeyWords (seen on surfaces from blends and 3D sketches). The kind with no thickness, a closed surface's volume taken out or added, is converted (Rust) |
| F-055 | An extrude on a sheet's edge, one sheet thick (a flat extension), as a tab | in progress | Built as a tab on a sketch of its outline in the sheet's plane where sketched bends follow (Unreleased): the seven parts with it now fold. SolidCraft keeps an extrude joined to a sheet out of the sheet (a later sheet metal feature rebuilds the body without it), so a sketched bend on it is refused ("the fold line must lie on a flat face of the sheet"). The same strip as `sheet.tab` in the sheet face's plane folds (checked on 0.56.0). Needs a tab sketch made from the extrude's profile and depth; 3 of 544 sheet metal parts |
| F-056 | Sheet metal and feature parity in the Python converter | open | Python now covers supported sketches, blends, sheet features, search, assembly joints and patterns. Remaining candidate ordering and fallback differences require end-to-end checks. |

## Bugs and known problems

| ID | Title | Status | Notes |
|---|---|---|---|
| B-001 | Suppressed instances have no SolidCraft equivalent | open | Brought across hidden and logged. They still count in a SolidCraft bill of materials |
| B-002 | Stored part bounding boxes sometimes off by a few mm on one axis | open | Seen in 3 of 22 assemblies; the other axes match exactly, so the boxes are probably stale. Only affects the check, not the conversion |
| B-003 | Referenced parts are found by exact file name only | open | 49 warnings in the GrabCAD set; those files really are missing or renamed in the uploads (`~~PART2.sldprt`, `Valve.SLDPRT`) |
| B-004 | Sitrak truck assembly parts have no bounding boxes | open | Its parts aren't in the download, so placements can't be cross-checked |
| B-005 | Linked property values (`"SW-Mass@…"`) copied as text, not evaluated | open |  |
| B-006 | Large compressed streams were cut at 1 MiB | fixed in 0.2.0 | Chunked ZLB blocks |
| B-007 | Thread-like faces: an edge winding many turns round a cylinder | open | SolidCraft's reader doesn't support a loop winding more than once; the solid comes in as surfaces (e.g. steam engine Base) |
| B-008 | Fitted blend (fillet) surfaces don't always meet their edges within tolerance | fixed in 0.3.0 | Fillets are now built from the true contact points: each spine point projected onto both supporting surfaces. Worst gap in the 4-part check went from 0.41 mm to 0.016 mm |
| B-009 | Blends of blends, and offsets of blends on some parts, left out | open | 28 faces (GRIPER and others) |
| B-010 | Self-intersecting tori and some spun surfaces need a seam SolidCraft can find | open | "face winding around a surface with no seam frame" |
| B-011 | An import of a non-project folder copies everything into the vault | fixed in 0.12.0 | A Documents folder was imported: 17 GB copied, and the import would have removed the vault's 40 designs from another project. Now checked first |
| B-012 | Tyre: one cone face per body is refused ("an edge lies 1.6 mm off the face's surface") | open | Our own check puts every edge of those cones within a nanometre, so this is in how the face is trimmed or read. Blocks all 42 tyre solids |
| B-013 | A few fillets still fall back to the fitted surface | open | Supports that are swept surfaces, degenerate cross-sections (GRIPER), and some Karman_101a fillets. Each is logged as a warning |
| B-014 | Conversion is slow on parts with many fillets on B-spline supports | open | Karman_101a takes about 2.5 minutes; pure-Python projection |
| B-015 | SolidCraft's own re-export loses faces of some converted parts | open | Insert Design of a vault assembly re-exports it as STEP and re-reads it; GT2_Bobbin_v2 then reports "a closed edge on an open curve" and opens. Our STEP reads closed; the loss is in the round trip. Report upstream with a public part |
| B-016 | Hidden and suppressed instances inside a linked subassembly are left out of its geometry | open | Deliberate (suppressed means absent), but a hidden instance is no longer just hidden: it can't be shown in the parent assembly |
| B-017 | Stopping the window's background job could leave its server running, and a second server could share its port | fixed in 0.7.0 | The server no longer allows port sharing. Found while testing; ordinary use (closing the black window) was not affected |
| B-018 | Plate Sand's sketch floated off the origin and lost its offset (0.14.0) | fixed in 0.15.0 | Found by the user in SolidCraft: construction diagonals and the offset dimension weren't carried |
| B-019 | Record numbering drifts in some 2015+ streams | open | PartT8: Fillet_c counted as class 717, the file tags it 0x85a8; objects the count doesn't see |
| B-020 | An arc of an older file (2013) gets its centre's mirror image | open | idler_differential_arm (both), Sketch1: no point record at the true centre; the point taken is its mirror across the chord. Needs the older files' handle numbering (F-039) or the mirrored centre tried against the solid |
| B-021 | A hole inside an arc's bulge is extruded as a lump | fixed in 0.17.1 | Loops were nested using each arc's chord, so Boom's fourth pin hole (inside an R2.275 round end) fell outside its outline and became an island. Arcs are now sampled along their sweep |
| B-022 | A rebuild result could be trusted against a stale SolidCraft | fixed in 0.17.2 | SolidCraft is rebuilt almost daily, and the check tools took whichever CLI they found, in silence: the installed 0.44.1 while the checkout stood at 0.47.0. `verify.kernel_status` now compares the CLI with the checkout (version, and the binary's build time against the checkout's last commit); `feature_check`, `rebuild_triage` and every conversion record the line and warn when it is stale |
| B-023 | PartT8's base rebuild is just beyond the match threshold on SolidCraft 0.50.0 | fixed in 0.18.0 | File-selected fillet edges now use `tangent_chain: false`, avoiding added propagated edges. PartT8 matches through Python (269 s) and Rust (267 s) within the normal 300-second budget; full regression is 21 / 22 with zero losses. Threshold unchanged |
| B-024 | Rust rebuild search allocates all sketch-plane combinations and runs out of memory | fixed in 0.18.0 | One NIST part has 293,932,800,000 combinations. The eager Vec allocation is replaced by a lazy Product iterator with ordered tests. The full 356-part memory-watched batch completed with no memory-limit terminations |
| B-025 | Through-all boss after an imported body indexes the previous feature at -1 | fixed in 0.18.0 | All 12 GrabCAD crashes are replaced by normal results; three now rebuild exactly. Full-batch exact matches rise from 26 to 29, with no previous match lost |
| B-026 | A repeated sketch with different boss contours could produce no valid rebuild | fixed in 0.19.0 | Centres and arc senses resolve from saved circular edges; `FACE_ID_2001` selects each feature's contours, and shared-sketch uses are filtered independently. Python and Rust rebuild the verified two-boss case |
| B-027 | Volume/area/box agreement alone can accept a geometrically wrong rebuild | fixed in 0.19.0 | Native conversion uses two-way boolean differences within the existing tolerance. If a boolean is unavailable, exact per-face surface/area/centre evidence is required. The read-only host uses that face check. Shifted-solid tests and host verification passed |
| B-028 | Sketch dimensions are lost across models, including shared-sketch selection | open | Sketch dimensions remain incomplete for missing, ambiguous and unsupported references. Validated point, line, arc and projected-edge operands are recovered where the saved measure agrees. Angular dimensions account for line direction and offset partners require a unique parallel match. Compare dimension retention and existing matches across the regression set. |
| B-029 | Named `edgeRadiusObject_c` fillet features become TBD | fixed in 0.19.0 | Three independent layouts confirm the feature ID and radius/edge record layout. The reader requires the saved Fillet type. Full rebuilds remain subject to F-006 search limits |
| B-030 | Read-only host face evidence can reject a native-matching revolved part | open | Native two-way difference accepts on the first try, but the host finds no matching face for a non-analytic face with no plane/cylinder descriptor. Installed and current-checkout inspection differ for that face although solid totals agree. Do not relax the tolerance; obtain reliable surface evidence or host support |
| B-031 | Dimension records without a usable class header | fixed in 0.19.0 | Classless parameters are classified only when decoded operand types and the saved measure agree. Compatible repeated records can inherit the explicit class. |
| B-032 | Sketch relation point references can use different numbering | fixed in 0.19.0 | Keep the primary ID+1 reading when valid. Direct or positional fallbacks are written only when exactly one reading passes the geometric checks. |
| B-033 | A sweep cut whose path lies in the profile's plane can't be built | fixed in 0.19.0 | A sweep with a profile in the path plane is written with a synthetic profile perpendicular to the path at its start. SolidCraft computes the mitre. Python and Rust tests cover the verified layout. Full-tree search limits remain F-050. |
| B-034 | Arc-centre distance operands were left unresolved | fixed in 0.19.0 | Resolved arc handles can supply centre-to-centre and centre-to-line distances when the saved measure agrees exactly. Ambiguous readings remain unwritten. |
| B-035 | The format reference swaps the two helix node numbers | fixed in 0.2.0 | Node 163 has the surface-helix layout in real files |
| B-036 | The import check (0.12.0) only protects the vault window run from this branch | open | The original report concerned launching the vault window from a different checkout, bypassing the import check. Verify the installed launcher and its selected checkout before reproducing an import. |
| B-037 | External point records and saved point order could be lost | fixed in 0.19.0 | Merge points found by the entity reader and preserve raw record order through contour filtering. Positional references must agree with the saved measure. |
| B-038 | A mirror's or pattern's repeated features kept their old ids after renumbering | fixed in 0.19.0 | Placed mirrors and patterns now remap their repeated-feature IDs along with other feature references. Python and Rust regression tests cover the renumbering. |
| B-039 | Relation-defined reference lines and circles could be missing | fixed in 0.19.0 | Recover construction references only from validated incidence, orientation and dimension evidence. Ambiguous combinations remain unwritten. |
| B-040 | SolidCraft refuses a round on an inside corner of a cut-out that ends at a bend line | open | Upstream tangency-labs/solidcraft#27298 (reported 2026-12-06, 0.56.0). Break-corner rounds next to a bend stop several sheet metal parts. A round on a cut-out corner away from bends, once ignored by SolidCraft, builds on 0.56.0. Refused up to 0.1 mm from the bend line, builds from 0.25 mm; a fix is in progress upstream (tangency-labs/solidcraft#27308) |
| B-041 | SolidCraft refuses a cut that reaches across a bend ("not supported yet at a slant, on a roll or across a bend") | open | Upstream, already reported: tangency-labs/solidcraft#21602, #24897, #9968 (0.56.0). A part converted to sheet metal whose last cut takes a strip with its bend and wall stops there; the search then tries every other choice until its time runs out |
| B-042 | An edge flange on edges next to rounded sheet corners: no position gives the part's size | fixed (Rust, unreleased) | SolidCraft runs a flange on past a round to the sharp corner its edge would make with the next one; with any setback it measures from the edge's own end. A setback of 1e-6 mm at each end that meets a round, with a tear for its relief, matches SolidWorks' flange exactly; the 6 parts (two designs, three variants each) rebuild |
| B-043 | A fillet naming the sides of a tab and of cuts whose sketches have no region numbering read | open | The fillet names each face by its feature and the side's number in its sketch's region (side 10 of a tab, say); where that numbering isn't read (the tab's and two cuts' sketches in one part), no face is found and the search tries other edges (at bends: refused, or smooth). Everything before it rebuilds; the part stops at that fillet |
| B-044 | A tube cut at one end by two through cuts on one face, with a round after them, doesn't rebuild with SolidCraft 0.58 | fixed (Rust, unreleased) | Not the cuts: the tube's sketch has a helper line from the origin to its outside, and the design the round's edges were looked for in (the one that stops at the round) didn't make it construction, so SolidCraft built the tube full there and no edge matched. Every design that stops for a pick now does; both parts (one design) rebuild |
| B-045 | Some parts taken as their stored solid arrive as open shells (volume 0) | fixed (Rust, unreleased) | In the sample machine about 100 bodies in some 20 parts: bodies imported into the part, a spiral sweep, two sheet-metal doors, a piston rod. The whole-machine STEP of the same parts has them closed. The STEP written from the solid sampled swept and spun surfaces, swapped u and v of SP-curves on spun ones, and left intersection and tolerant edges off their surfaces. Of the 1221 bought parts' solids, open bodies went from 101 to 26 and none closed before is open. Then periodic B-spline surfaces, edges stored twice and ring edges' vertices: 13 open bodies left in 7 parts (SolidCraft 0.60.1): one B-spline pipe bend SolidCraft does not take (a face round an open surface of revolution with one bound), the rest large parts with SP-curves far off their faces. Then blends on swept surfaces, offsets of swept and B-surfaces and nearly closed B-spline rings: one more part closed, and of the large parts that timed out 4 closed. Left: the pipe bend; two bought parts whose tolerant edges are up to 1 mm off in the source (SolidCraft can't put pcurves on them); a surface body that is a surface in the source too; in a welded assembly part, faces on a closed B-surface whose trims SolidCraft puts past the surface's range (its seam step), and edges 2 mm off; one large part still past 300 s |

## Previous duplicate IDs

Earlier revisions used the same IDs for several different entries. The current
IDs for sketch relations and search speed are F-049 and F-050. The helix
reference, vault import check, saved point order, placed-tree renumbering and
relation-defined references are B-035 through B-039 respectively. Older
changelog entries retain their original IDs.

The sheet metal branch (`feature/sheet-metal`) used F-049 to F-054 and B-035 to B-040
for its own entries; merged here they are F-051 to F-056 and B-040 to B-045, in the
same order.
