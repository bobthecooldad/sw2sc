# Development working log

## 2027-01-02: picked regions with curves the sketch has no record of

`direct` left these regions unread without saying so, and the extrude or cut took another outline of
its sketch. `edge_regions` can list the ways to take such curves from the sketch and the body so far.
`direct` now takes a way only where the list is complete and has one, or where one alone fits the box
the record keeps for each region. Otherwise the feature is suppressed and the report says how many
ways there were. Rust only: Python still settles these in its search.

More boxes are read: they lie 4 to 16 bytes after a region's edges, and only 4, 8 and 12 were tried. A
box that fits no way rules none out, as some are of an earlier size of the sketch: see
`docs/clean-room.md`. For the same reason no circle is drawn from a box where another region of the
sketch has an outdated one. Where a region's outline and its hole are one run of edges, the box now tells
which is the outline. Before, one part got round pockets in place of square ones.

In 419 private parts, 155 features of 80 parts have such regions. 39 are taken: 31 with one way and 8
where the boxes leave one of several. 116 are suppressed: 64 with no way found and 52 with several.
Converted with and without this, 124 parts match their saved solid in volume, area and box (121
before), and none stops matching. Of the 67 changed designs measured on both sides, the volume is
nearer in 29, further in 21 and the same in 17. Three parts that gave a solid no longer do, and nine
more do.

## 2027-01-02: where a sketch's transform is

`read.rs` looked for the sketch's own transform in the last 184 bytes of its record and took the
last one there. In some records it lies further in, so the sketch fell back to a plane reference,
often the Front plane. In others the last one is a second transform that doesn't place the sketch, so
its plane was lost. `planes::own_transform` now finds the two by the bytes that close them, and takes
the first. 3D sketches are left out, as they have no plane.

A first version combined the two. The volumes agreed, and the pictures of two parts showed features
on the opposite side. The points that extrudes measure their depth from settle it: see
`docs/clean-room.md`.

Of 419 private parts converted with and without this, 23 more match their saved solid in volume,
area and box (105, from 82), none stop matching, and all 23 show no difference in 11 views. 194
designs change. Of the 146 measured on both sides, the volume is nearer in 55, further in 26 and the
same in 65; where the box changes it is nearer in 69 and further in 5. Eleven more parts run past 90
seconds: their cuts now reach the body, and the rounds and chamfers after them are slow to place.

## 2027-01-01: large sketches, regions between two circles, and the memory limit

- Problem: a private part of one imported body and one extrusion never finished reading. Its sketch
  has 4,856 points and 739 curves with handle tags of no known class, and each was fitted to an
  ellipse by trying every pair of points about every centre. The entry on curve records read as
  points below left this search open.
- Change: a centre's half-axes are worked out once in Rust too, as in Python, and in both the point
  opposite another is looked up by its place in whole tolerances. Points that pass are measured as
  before, in the same order.
- Result: reading that part went from over 200 s to about 7 s in Rust and 22 s in Python.
- Problem: a boss on five regions of two crossing circles and two tangent lines was built on three of
  them. One circle is a model edge, which the record numbers but draws nowhere, so the region had no
  side for it, and two regions between the same two circles read alike.
- Change: the side the record gives for such a curve is kept. Its curve's direction is not known, but
  it is the same in every region, and no region lies outside both of two circles and is bounded by them
  alone. Where that leaves one direction, the regions get their sides. Otherwise nothing changes.
- Result: that part rebuilds from its 8 features in 21 s, where it found no match in 400 s. 88 parts
  that rebuilt before, of 1 to 48 s each, all still rebuild (SolidCraft 0.79.0).
- Problem: `tools/process_limit.py` measured only the process it started. In a virtual environment on
  Windows that is a small launcher, so the limit never applied and its test failed.
- Change: it adds up the process and all it started.
- Open: a chamfer on two stacked tubes is refused edges: its record names four edges, the saved solid
  has three chamfers, and the search picks a bore's edge in place of an outer one.

## 2027-01-01: extrusions up to a sketch point

- Problem: 11 private parts have an extrusion that ends at a point and had no depth, so the whole
  part stayed a plain solid. The point's reference was only read in the layout of the issue #5
  samples, and never for a second direction.
- Change: where the end spec names its points with their places in the model, the depths are taken
  from those: both sides where there are two, one span to try where there is one. The shape check
  still decides. The layout is in `docs/clean-room.md`.
- Result: one private part, a washer, rebuilds from its 3 features in both converters (SolidCraft 0.79.0).
  Nine others now have their depths but still open as solids, mostly for sweeps, revolves and fillets
  not read yet. The 88 private parts that rebuilt before all still rebuild.
- Open: an extrusion that also starts at a point (two parts), and one that ends at a model vertex
  (`moEndPointRef_w`, one part).

## 2027-01-02: separate pieces in one solid region

- Found by evaluating delivered parts and looking at their volume. Six private parts opened with no
  volume at all, and others opened with the volume of their pins taken away from the body's.
- `_solids_of_region` (Rust `solids_of_region`) gives each shell with its material inside a solid of
  its own, and puts a hollow in the closest solid round it. Where the largest shell's side can't be
  told, the shells are kept together as before.
- Open: a shell with no edges, such as a whole ball, has no side this way and stays a hollow.

## 2027-01-01: picked regions written as one run

- Seen: eight private parts stopped with "a region's edges do not close". In five of them, seven regions
  are an outline and its holes in one run, with several curves in a loop. The reader took each curve that
  lacks a neighbour for a whole loop of its own, which only holds for circles.
- Change: the edges that go from one loop to the next and back are told from curves and left out, each
  loop is made from the curves that name each other, and a curve in two pieces is joined (layout in
  `docs/clean-room.md`). A loop that does not close then is still not read.
- Change: a loop without its last piece is closed where only its first edge names that piece, and its
  side is left open where nothing says it. Python now has this rule as well as Rust.
- Checked: over the 170 private parts that pick regions, all seven regions and one gear outline of 51
  edges now close, and no region that closed before closes differently. Two parts then have all their
  regions read. In three a loop names a curve number with no record, which goes on as an edge of the body,
  and the gear rebuilds from its four features so: volume and area are those of the saved solid and the
  pictures agree in 11 views. In the sixth the curves read close no region. Those five still stop, at a
  fillet or a chamfer.
- Not done: two private parts keep the message. In one the loop's first and last edges name different curves.

## 2027-01-02: edges that can't all be named

`solve` names a round's edges by trying assignments of faces. Where a few of them can't be named
together, it finds that out only after every order of the others (a plate's like holes, say), up to
its budget for each start: 2 to 4 seconds. `candidates_less_one` then asks again without each edge
and each face, 48 searches on one part. `sides_clash` first searches the edges on one feature's sides
by themselves, with a twentieth of the budget. Other features' sides are not told apart there, so
finding nothing holds for the whole set too. It counts only if that small search looked at
everything.

Of 419 private parts converted with and without this, the 386 that finish within 90 seconds on both
sides give the same design or error, byte for byte. Two that took over 90 seconds take 7 and 19. 28 parts still run past
90 seconds, for other reasons.

## 2026-12-29: projected points, shell construction and import edges

- Feature placement now remaps sketch references in through-point planes. Projected corners are
  checked with dimension edits in both directions, since a corner can disappear on one side only.
- A cylindrical shell can be written from its decoded bore and thickness when the recorded rim
  radius equals the thickness. The ordinary shell remains a separate candidate.
- Recorded sketch relations can link detached construction points to distinct imported spline
  edges. A source-confirmed import can also be retried without snapping tolerant edges when the
  snapped version fails a later operation. Full shape verification remains required.
- An empty profile supplies no usable extrusion volume bound. Search continues without that bound.
- The preceding frozen delivery run verified 127 of 200 parts by shape and dimensions, with five
  gains and no losses against its baseline. The subsequent changes require their own full run.

## 2026-12-28: circular bosses with terminal rounds

When a final round is taller than a circular boss and its source edges identify all of the boss's
circular ends, both rebuild searches can try radial revolutions. The section centers follow linked
sketch points, and the source diameter, boss height and round radius drive the section dimensions.
The ordinary fillet remains a separate candidate. A source-backed prototype and a Rust writer output
with selected preceding features passed the shape and dimension checks. Automatic search selection
and broader corpus verification remain open.

## 2026-12-28: parallel angle dimensions and front-view comparison

An angle of zero or 180 degrees on the same two lines as a recorded parallel relation is
retained as a reference dimension. Synthetic controls keep unrelated and non-collinear angles
driving. A slight front-view yaw avoids a rasterization artifact observed at exact alignment.
The shape comparison thresholds and surface checks remain unchanged. Focused controls still
reject a displaced shape. Full corpus verification remains open.

## 2026-12-28: point relations on circular model edges

Both writers retain a point's incidence on a model-edge circle when the source record names the
edge and its centre, rim and raw point agree geometrically. The writers add a construction circle
and hold the recorded edge points while allowing the related point to move along it. Synthetic
tests cover incidence, reuse and rejection of conflicting records. A source-backed delivery probe
passed the affected dimension responses and the full shape check. The selected rebuild and broader
corpus still require verification with the updated writers.

## 2026-12-28: circular sweep profiles in Python

The Python reader now recognizes a sweep with one diameter dimension and a path sketch. The writer
creates an editable circular profile square to the path, as the Rust writer already does. Synthetic
tests cover the diameter record, profile frame, and linked parameter. A source-record check confirms
the diameter and path are read. Full-part shape and dimension verification remains open.

This log records shareable findings and handoff information. The [roadmap](../ROADMAP.md)
lists open work and [clean-room notes](clean-room.md) describe the format evidence.
Keep detailed local diagnostics in the ignored working log. Describe inputs by their
record structure and behavior. Avoid file-specific tests, identifiers and expectations.

## 2026-12-28: dimensions on points outside a profile

- A blind extrusion passed all shape and picture checks. Its checker reported one failure
  because a dimension moved only a placed point on a construction line. The checker now
  verifies that distance in the solved SolidCraft sketch after an edit. This applies only
  when the source distance measures a point outside the curves of the sole extrusion
  profile, and the edited distance must agree between the same points.
- The existing delivery now passes all 51 dimension checks. Fifty change the solid and
  one changes the sketch. Generated controls also refuse this result when the source
  point belongs to a profile curve.

## 2026-12-28: reading sketch lettering records

- Both readers retain text and closed contour samples, including an inline definition
  of a font record in addition to a class reference. The reader parity tool compares
  those fields with the rest of the sketch. The converter keeps the saved solid where
  text still blocks a rebuild.
- A generated SolidCraft 0.75.0 control kept supplied outlines on a frozen straight
  text link, including after reopening the extrusion. Editing its words and height
  rebuilt the outlines and extrusion. A frozen link on a guide still regenerated its
  outlines during the path pass.

## 2026-12-28: linked files in the Python converter

- `sw2sc/linked.py` (`python -m sw2sc linked`) is the Python side of `sw2sc-linked`. Each part is converted in a
  process of its own, ended after `--part-time`, then converted as its solid. A part is read as one configuration
  by `swfile.keep_configuration`. Joints are made on frames over stand-in parts, as in the Rust.
- On four real assemblies with `--solids` and one with trees, Python and Rust wrote the same files, counts and
  notes (by what and which). With trees the Python search is slower: on one assembly Rust gave one part a tree
  within 200 s that Python did not.
- `test_left_out`'s narrower-fillet test fails with and without this change.

## 2026-12-28: feature trees and component patterns in linked files

- `sw2sc-linked` rebuilds each part's tree by default, several parts at once. A tree is checked by the converter
  against the solid of the configuration placed. Past `--part-time` seconds (300) SolidCraft is ended and the part
  comes in as its solid, noted. `--solids` skips the trees.
- Component patterns are found and checked on the placements alone (small cubes stand for the parts), then written
  into each `.scasm`; where a part would move with them they stay placements. Joints and patterns are each tried
  and left out if the saved file opens with a part moved.
- Fixed: the retry without joints started from the file that already held them.

## 2026-12-28: linked files that were wrong without saying so

- A library screw got another size's solid: the id an assembly saves for a configuration can be out of date.
  `sw2sc-linked` now finds the configuration by name in the part file, and checks each solid's box against the one
  SolidWorks saved. See [clean-room notes](clean-room.md).
- A part whose solid SolidCraft refused vanished from the assembly while the report said all matched. Such parts,
  missing files and unplaceable placements are now noted, counted as not matching, and give exit code 2.
- Where a part file doesn't tell which solid is the placed configuration's, its placements don't count as matching.
  That includes configurations that share a solid and were never saved with one of their own.

## 2026-12-27: an assembly as linked files

- An importer plugin hands SolidCraft one design, so a large assembly became one file with every part's geometry:
  slow to open, and too large for the memory of an ordinary computer. `sw2sc-linked` writes one file per part and one
  per assembly instead, linked as SolidWorks has them.
- A part placed in several configurations gets a file for each. The number in a solid's stream name is the id the
  assembly's tree gives the configuration placed, so each file gets its own solid where the part file holds one.
- Mates become joints on the placements only, as the parts' faces are in files of their own. An assembly whose joints
  would move a part is written without them.
- One machine of about 6,000 placed parts was imported: 6,002 of 6,003 are where SolidWorks has them. The converter
  itself gave the same result as before on all 424 local parts tried (340 rebuilt, none lost).
- Not done: the Python converter has no counterpart, and patterns come as single placements.

## 2026-12-27: chamfer directions per edge, thin extrudes with no depth

- SolidWorks' chamfer direction goes with each edge's own faces; SolidCraft has one for a whole feature. Where
  chamfering each edge alone shows some lie on the part's surfaces only the other way round, those are written as
  a second feature. The part tried with it gets two split chamfers and still does not rebuild: a hole's sketch
  plane, other chamfer edges and a boss face also differ, and the search runs out of time.
- A thin extrude whose KeyWords element lists only its thickness was left unread. It is now read as ending at a
  face. Two parts with such features now read them all; neither rebuilds, for other features, so that end is
  not yet confirmed against a part.

## 2026-12-25 — Old files: faces written outside a round

- Public test part from issue 20: 0 of 7 fillets read before, 6 now. Three layout causes (longer save record,
  a second end mark, longer lists) and faces numbered by the stream's records for those written before the first
  round. The seventh has one face no reading names.
- A second part from the issue (3 chamfers, 2 face fillets) is unchanged: the records' numbering drifts inside
  its stream, so the numbers of its faces cannot be told yet.

## 2026-12-25: relations lost with their point handles

- Some files number the point handles in sketch relations by a tag their class numbering gives no handle class
  (none, or another class's), so every relation naming a point was dropped. The tag is now read as a point
  where a relation of that sketch needs a point there (two points made level or upright, a midpoint, a
  symmetry) and no relation uses it as a curve. Each relation's geometry is still checked before it is written.
- Looked at for dimensions that change nothing: the other cases seen are sketches whose own records leave the
  geometry free of the dimension, features that remove no material, and single losses not fixed here (a
  curve handle numbered apart from the lines', an offset relation, an undecoded relation kind 32).

## 2026-12-24: a circle stored twice

- A cut over a whole sketch made one hole more than its solid has. That circle alone had two whole-circle
  records at one place, both with segment number 0 (no face). The rebuild now tries the profile without such a
  circle first. The part arrives as a tree with the right volume; a sliver of one face still differs, so its
  shape check fails.

## 2026-12-23 — Dimensions that don't drive the rebuilt part

- The local parts that arrive as trees were checked by changing each dimension: 27 fail, with 84 dimensions.
  About 43 are the converter's (34 a wrong value or kind, or not read; 5 tied to a curve not read; 4 conflicts),
  3 come from lost relations, 4 are refusals of SolidCraft's, and about 34 the check can't see change: a
  symmetrical move, one a later feature hides, or one that seems to drive reference geometry only. Those still
  count as failures.
- Fixed generically in both converters: relations no longer in force, the record in force of a dimension, and
  the numbering of the points relations name. Also construction circles only a record holds, sizes by the circle's
  place, and angles to model edges: in every fifth local part 1115 of 1175 dimensions read are written, 1082 before.
- That build's plugin run on SolidCraft 0.69.1 gave 21 trees from 28 such parts, 20 with the right shape. With the
  check below, 34 dimensions still fail in 18 of the 21, against 84 in 27 trees before. Two trees pass on every
  dimension; a third passes but has none.
- Since then relations also name curves by record place, and virtual sharps are not pinned. In the next plugin run
  23 of the 28 parts arrive as trees, 21 with the right shape; one of the two new ones is up to 0.0025 mm off. Only
  one more tree passes the dimension check. The relations gained are right, but don't settle the other dimensions.
- Of those that still fail, in 6 near-copies the source's own relations leave half the outline loose: those that tied
  it are marked as not in force. When the size changes, SolidCraft's solver refuses, or folds the outline and the
  fillet on it fails. In 3 more no relation read ties the cut's inner outline to the dimensions; the four not in
  force there only put a line's own end on it. No constraints are made up for either.
- That relations marked so are dead was tested on every sixth local part: 1499 of 1677 marked in force hold exactly
  in the saved sketch, 346 of 1521 marked not in force, and 479 of 3198 made up by swapping operands. 705 of the
  1521 name a curve that can't be found and 105 repeat one in force. In the 6 near-copies the 16 that mirrored
  the left half to the right name a centre line that no record holds any more; its number is now another line's.
- The check now looks closer before it says a dimension does nothing. It compares the solid's corners and round
  edges, which show a symmetrical move, and the body right after the dimension's own feature, which a later feature
  may hide (outcome `hidden`). Two right and three wrong control models were added; all wrong ones are rejected.
- A dimension now counts as reference only when the source's other relations and dimensions settle every profile
  curve without it (`plugin/tools/source_freedom.py`). The old rule followed links, called two dimensions that do
  change the solid references, and could not judge a sketch with circles. A right and a wrong control were added.
  On the earlier run's trees the new rule accepts 2 of 36 silent sketch dimensions and none of 158 that respond.
- Open: sketches whose profile hangs on relations marked as not in force, where the check rightly stays unsure;
  offsets, now most of what stays unwritten; and relations whose handle tag has no class in the table (about 4 of 92
  local parts), where a tag means one kind throughout a part.

## 2026-12-23 — Fully read parts that stayed solids

- Each fully read local part that stays a solid was rebuilt for 60 s and sorted by where the search ends. Four
  faults were found that way and fixed: a boss's Merge result setting was not read, a sweep's path kept its old
  number in the delivered design, the edge search tried holes and slots on a plate's outline first, and faces
  were compared by the line that cuts a round one open.
- Merge result is a number just before the object that holds the end of a boss: 8 bytes before its tag up to
  file version 9000, 12 from version 10000. 1 merges, 0 stays a body of its own. 41 of 457 local parts have
  such a boss; none of them was a tree before. Only bosses are read, not revolves or sweeps.
- A mirror's or pattern's copied faces all carry one number from 32768 up, or a few. What tells the few apart
  is not known, so they are not told apart.
- Of 12 parts with a round whose edges could be named one by one but not together, five get past it with the
  fallbacks in the changelog and stop at a later feature. None is a tree yet.
- Open: a part that ends in one refused chamfer or fillet, and a boss or cut that builds but never as the part.

## 2026-12-23 — Which sketch curve made a side face

- A side face's number in a round's or chamfer's record is the number before the id in the record of the sketch
  curve it was made from. On 26 parts whose trees were already right, all 11 rounds between side faces that have
  such records were named exactly. It names every side face for 516 of 791 local rounds and chamfers.
- Not named: files whose sketches have no such records (mostly older ones), curves no longer in the sketch, and
  faces of imported bodies, mirrors and patterns. Those are still searched for.
- 72 parts stuck at a round or chamfer were rebuilt outside the plugin: nine give a tree of the right shape. Not
  yet checked in the plugin.
- A two-distance chamfer has its second distance as D3, not D2: 15 of 278 local chamfers. Three more parts then
  give a tree, also outside the plugin.
- 1739 local profile sketches were compared with their curves' own records. A line's flag 0 there means
  construction: 520 such lines were read as part of the outline, and are not now. Five arcs read as full circles
  are now arcs. The records also keep curves deleted since, in parts that already work too, so a curve only they
  have is not added.
- A picked region can end at an edge of the body the sketch lies on (80 bosses and cuts in 47 local parts name a curve
  the sketch has no record of). The rebuild looks for it among the body's edges in the sketch's plane that meet the
  curves beside it, and draws it in the sketch, without a constraint to the edge: it does not follow the body when that
  is changed.
- Some such numbers are curves deleted and drawn again since. The rebuild tries the sketch's own curves that no region
  names first. In a count over the 457 local parts, by the sketch alone and without a rebuild, 29 bosses and cuts have
  a way to close their regions so, and 40 do not: those need an edge of the body, or are still not read.
- Sketch splines are read with the curve their record stores. In 22 of the 457 local parts what is read changes.
- The copy of a sketch used again goes to the feature with the id before its own. In 81 copies of 44 local parts that
  could be checked, 40 went to another feature before; now 2 do, both of features not yet read.
- An extrude's end over one picked region is no longer taken for a side by fillets and chamfers. In the 457 local
  parts (8 of them not checked: too large, or not read) 17 fillets and chamfers of 12 parts are read differently.
- None of these reading changes turned another local part into an editable tree yet. The 23 usual and 28 hard local
  parts give the same results with them as before.
- Extrudes with a draft angle are now written with it. 17 local parts list one; five of them are read as far as their
  extrudes. Open: which way the walls lean is not read but tried, inwards first.
- The list of outlines a boss or cut picks has a kind before it. In 105 local features it is 1, the outlines
  named; in 17 it is 2, and the outline named is no choice: regions picked with it stand (checked on one part by
  volume), else the whole sketch is used. One is 3, not understood.
- Open: rounds SolidCraft calls larger than the faces beside them although their edges are now named.

## 2026-12-23 — Sketches that follow their face

- Every sketch was written on a fixed plane. Of 196 sketches in 51 delivered local parts, 117 lie away from the
  origin. On copies of the 32 trees where a sketch lies in the plane of exactly one flat face, putting it on that
  face kept volume, area and position in 30; in two a face reference was lost. The converter tries such sketches one
  by one then, and leaves the fixed plane where the solid does not hold.
- A plate with a round on both edges, each half its thickness, refused any thicker size, because its cut stayed
  below the new top. With the cut's sketch on the face, the three thicker sizes tried build on 0.69.1.
- Not done: sketches on a plane feature, planes where several faces lie, and faces that aren't flat.

## 2026-12-23 — Fillets SolidCraft refuses, and fillets of old files

- A tester's part stopped at a fillet SolidCraft refuses because it is as wide as a round face beside its edge.
  Generated cases show the same on 0.68.0 and 0.69.1 for an open edge, at radii from 0.2 to 400 mm. One
  0.0001 mm smaller builds, so such a fillet is now written that much smaller. Others that never build are
  kept suppressed, within the limits in the changelog. A part delivered so is reported as not the original shape.
- Not verified: the tester's own part, which is not here. No local part has this refusal, so this rests on
  generated parts, among them wrong ones that must be refused, and on test copies of a real part in the plugin
  on 0.68.0 and 0.69.1: with the radius of its fillet made too large it keeps its tree with that fillet
  suppressed, and with a cut 0.05 mm deeper as well it stays the imported solid.
- Of 22 local parts that stop at another refused fillet or chamfer, none has gained a tree with one suppressed.
  In the one traced to its end a later sketch stops the tree too.
- Old files name faces by number (layout in clean-room.md). Of 48 unread fillets and chamfers in 13 parts, 36
  are now read, and 2 more give their radius only. Three of them are chamfers whose distance has no name in the
  record: it is the value their dimension shows, taken where KeyWords lists the same one. No part becomes fully read by it: each has other unread features.
- Not read: fillets between two faces, and numbers of faces first written
  outside a fillet or chamfer.

## 2026-12-23 — Pattern dimensions in older files, and a volume check that never ran

- An older file of the public part with 49 features built a solid of the right volume with patterned holes in
  wrong places: a direction was not read and a spacing of 2 inches was read as 1.9. Older files store a
  pattern's dimension without the empty text before its value, and a named line 8 bytes nearer its name.
- Result: 9 of 457 parts are read differently, and that part now gets its whole tree, shape verified, in
  `convert_one` (277 s with five other parts running). The plugin delivers the tree in 143 s. The separate
  checks of the delivered model still fail: 10 problems in the shape and picture check, with surfaces up to
  0.0025 mm apart, and 13 in the check of its 86 dimensions.
- The check that the features left can still add what a build is short of was switched off for every part
  without a scale feature. It now runs, and allows for rounds that fill inside corners. In the first of the
  two passes of the search, an estimate of what rounds and holes of known size are likely to add or take also
  turns it back. The second pass leaves the estimate out.
- Result: all 347 fully read parts were rebuilt with and without this check at a 60 s limit: 177 trees both
  times, none lost and none gained. One part that ran past the limit now ends in time, as a plain solid.
- Not solved: five other parts still use the whole time and come back as plain solids. Each has a step
  before its last ones whose volume is wrong.

## 2026-12-22 — Boss or cut from the record, and outlines completed again

- An extrude's record says boss or cut (layout in clean-room.md). A thin cut has the mark of a boss: a first
  version without that exception lost the tree of one part. 254 extrudes in 126 of 457 parts are now read as
  the other kind. In most of these the search tried both kinds already, so of 60 parts opened in the plugin
  none gained a tree and none of the 23 that had one lost it.
- A tester reported sketches whose curves read in 0.19.0 and not since. No sketch here lost all its curves
  except placement sketches of holes that now lie right. But outlines had lost single curves without a
  note since the change that completes a line with one end from the free points: the sketch's curve
  records, which gave them, were no longer read there. They are now, where every record reads and they
  hold each curve read and one more for each such line.
- Result: more curves in 76 sketches of 54 parts, no dimension lost. These 54 were rebuilt with both versions
  and a 60 s limit: 6 trees instead of 5, none lost.
- Not shown: that the tester's own part is among those this helps. Its message was not reproduced here.

## 2026-12-22 — More room inside the plugin's 300 s

- Problem: the two public parts of 43 and 49 features needed most of the plugin's 300 s, up to 273 s.
- The shape was compared twice, once in the search's own form and once as delivered. Now only the
  delivered form is compared. If anything in it changes after that, the whole comparison runs again.
- The search for a fillet's edges ran once for each of up to 40 ways earlier fillets left open, though
  these mostly differ in faces this fillet never asks about. Where such a way found nothing, the ones
  that differ elsewhere only are left out. On the part with 49 features this took 23.6 s in
  `convert_one` and takes 1.8 s. Answers are the same on 40,000 random cases in Rust and 12,000 in Python.
- Different ways to make a cut often come to the same solid. The search now goes on from such a solid
  once. It has to be the same edge by edge, with the same sketches, bosses and choices left, and the
  first search must have run to its end. A tree with a mirror, pattern or sheet metal still to come is
  searched as before.
- A build is given up where only holes are left and they cannot take away what is too much.
- Result from the plugin with SolidCraft 0.69.1, with and without these changes within the same hour:
  185 s instead of 211 s and 191 s instead of 265 s, shape and pictures verified for both. The computer
  was in use for other work as well, so the times vary from run to run. These two and 17 more parts have
  the same design as without these changes, apart from the metadata.
- Check that a wrong model is still refused: in a test copy of the plugin the last sketch was moved by
  0.3 mm after the search had accepted the design. 15 of 16 parts came back as plain solids. In the
  16th that cut reaches past the part, so its solid stays the same, and it was rightly accepted.
- Not solved: a part whose tree cannot be rebuilt may still use the whole time. Where fillets follow
  the last hole, nothing certain says how much they can take away.

## 2026-12-22 — Where the plugin's 300 s go

- Problem: two public parts of 43 and 49 features have their whole tree from `convert_one` and came
  back as plain solids from the plugin, at its limit of 300 s.
- Cause, from a log of every call: SolidCraft built the same solid several times. The design was staged
  again to list its edges or faces, with every later sketch in it, and again for each comparison. On
  the second part the search for the edges of one fillet alone took 81 s inside the plugin.
- Change, in the Rust converter: the plugin keeps the last four designs it measured and does not stage
  one that is staged already. Designs count as the same only when all their bytes are. Edges and faces
  are asked of a design built just before when the new one has only sketches more. The edge matching
  works on numbers instead of names; on 40,000 random cases it gave the same answers as before. The
  Python converter starts SolidCraft for each question, so it has nothing to keep.
- Result with SolidCraft 0.68.0, no other conversion beside it on its cores: both parts arrive with
  their tree, in 248 s and 244 s. With 0.69.1 and the note on empty cuts accepted: 238 s and 270 s.
  Shape and pictures are verified with both. Each still has 22 dimension problems; on the second these are the same as in
  the tree from `convert_one` before the change. A slower computer can still run into the limit.
- With 0.68.0, 16 parts that had a tree before have the same design after, apart from the metadata. The slowest of
  them took 55 s, before 150 s (three parts ran side by side).

## 2026-12-22 — Edges where two surfaces cross

- Problem: one part that the plugin of pull request 19 delivers with its whole tree came back as a
  plain solid.
- Cause: an edge fitted to the line where two surfaces cross was accepted when its samples lay within
  0.00001 mm of it. That is also SolidCraft's limit, and between the samples three edges lay up to
  0.000019 mm off. SolidCraft then refuses to cut with the solid, so the plugin cannot measure both
  differences between the saved and the rebuilt shape, and it rightly does not call them the same.
  The command line compares the faces in that case, so it did deliver the part.
- Change: in both converters the samples must lie within 0.000001 mm. The first samples also no longer
  fall on the very points the edge was fitted through, where no error can show. The check is unchanged.
- Result: the plugin delivers the part again. Of 59 sample solids SolidCraft refuses to model with 4,
  before 5, and it takes every one it took before. One more has fewer edges off their surfaces (13,
  before 21). Another has 4, before 2: its largest gap, 0.65 mm, is the same as before and not explained.

## 2026-12-22 — The command line is not the plugin

- `convert_one` can finish a comparison it has begun after 300 s; the plugin stops for good there.
  A public part of 49 features arrives with its tree from `convert_one` in 217 s on a quiet machine, and
  as a plain solid from the plugin (`solidcraft-cli plugin test`). Count a slow part as delivered only
  after it has been through the plugin. Which call uses the time there isn't measured yet.
- Sample of 60 parts against the release branch, both judged by the current checks: whole trees
  14 to 15 and none lost, from `convert_one`. Parts with shape, pictures and every dimension verified:
  8 before. The sample was converted before the last merges; the parts that keep their tree were
  converted again after them, with one more tree, and 12 of them now pass everything.
- Of 457 parts, 344 are read fully (325 on the release branch) and none is lost. 62 fillets and
  chamfers read better and 19 score lower: 14 full rounds, which this cannot judge, one that is right
  by its geometry, and 4 chamfers along a split that isn't read.
## 2026-12-22 — Points with another mark

- Problem: curves name their ends by place in the sketch's list of points. Some point records have
  another mark before x and y and were taken for curves, so every later place was off by one or more.
- Change: a point is told from a curve by the layout of the record (clean-room notes), in both
  converters.
- Measured on 457 parts with the Python reader: 1,087 such records in 385 flat sketches of 80 parts,
  sketches absorbed by other features included. In those sketches, arcs whose two ends lie equally far
  from their centre go from 148 to 279, arcs where they do not from 94 to 9, and arcs with an end that
  is not read from 55 to 9. No sketch gets worse. The 9 arcs left are not explained.
- The readings of these 80 parts change. No part that was fully read is lost and none gains a problem.
  In one part 45 features that were unknown are now named.

## 2026-12-22 — Sweep path from the sketch's chain

- Problem: a sweep was given every curve of its path sketch, so one more line in it broke the path.
- Change: the path is the sketch's own chain (`moSketchChain_c`), its arcs drawn the way their records
  say. Where the chain does not read or join, all curves are given as before.
- Measured on one public part: the sweep now builds with the saved solid's volume and area. The part
  still comes as a plain solid: its saved solid is turned a quarter turn from where its sketches lie,
  and no record of that turn was found. So no sweep is verified by this change yet.

## 2026-12-22 — Picked sketch regions

- Problem: an extrude of part of a sketch was tried with the whole sketch and a few guessed loops, so a
  fully read part could still end as a plain solid.
- Change: the regions and outlines picked are read from the extrude's own record (layout in the
  clean-room notes) and given to SolidCraft by their curves and the side of each. The search then
  tries no other loops for that extrude.
- Measured on a sample of 30 parts, with the Rust converter: two more parts get their tree. One
  is verified against the saved solid. The other's surfaces lie within 0.0025 mm, but two of its eleven
  pictures differ by a column of pixels at the outline, so it is not verified. The 15 parts of the
  samples that had a tree before still have one; the two that failed the picture check still fail it.
- Not done: 117 of the 199 extrudes with picked regions are not read, 81 of them for a curve that is not
  found. Regions cut off by an edge of the model have no counterpart in the sketch. A hole
  that a sketch line crosses is filled when its region is written. Revolves are not looked at.
- The regions add curves and settle arc directions only in the sketches of extrudes that pick them.
- Follow-up: an outline picked whole can be named by all its curves, and only one named by a single
  curve was read. In 6 extrudes of the 457 parts the choice came out short of such an outline, so the
  right tree could not be found. The count in front of the numbers is now read, and 8 more extrudes
  get their choice from it. In 11 such an outline is noticed but does not match one outline of the
  sketch; these are tried as before. Outlines that are all the sketch has (13 extrudes) are no
  longer a choice. Of the sample of 60 parts, the 15 that had a tree before the regions were read
  keep it, with the same check results. No part gains a tree from this follow-up yet.

## 2026-12-22 — Hidden sketches

- Problem: a sketch no feature uses is drawn over the delivered part, also where the source
  hides it. On one public part this was the only difference in the pictures.
- Change: the display states name each feature as shown or hidden. A sketch hidden in every
  display state is hidden in the design. Which state is the active one is not read, so a
  sketch hidden in only some stays shown. Any record that reads otherwise hides nothing.
- Evidence, in 11 public files saved by 2018: all have one shown and one hidden state object.
  No solid feature is hidden in any. In two files a sketch no feature uses is shown in the first
  state, and the saved preview draws it: a rectangle with its four corner points, and an arc
  with two arrowheads. In the second of them another such sketch, a cross, is hidden and not
  in the preview. The first part's two are hidden in both of its states and not in its preview.
- Measured: hiding the recorded sketches in that part's delivered file makes all eleven
  pictures match, where ten differed. The older files compared name no feature in their display
  states, so nothing is hidden in them.

## 2026-12-22 — Distances from model edges, and ends at a sketch point

- Problem: a distance from a model edge named a line that was not read, and was given to a
  neighbouring line that happened to fit. That conflicted with the sketch's own relations or
  did nothing. An extrude that ends at a sketch point had a fixed length, so the dimension
  placing the point had no effect.
- Change: a curve on a model edge is read at its place among the curve records, and a distance
  names its line by that place where most of the sketch's distances measure exactly right so.
  The line is drawn as construction and the ends of the edge are fixed, since the edge belongs
  to another feature. An extrude's end refers to the sketch point where that point lies exactly
  at the depth found; otherwise the depth stays a number.
- Measured on 13 parts and two larger public ones: one part went from 4 to 6 of 6 dimensions,
  the second larger one from 97 to 104 of 126, and no dimension that worked was lost. Over 351
  sketches 30 more dimensions are written and 23 moved to the line they name. Three of the newly
  written ones have no effect: two are in a sketch no feature uses.
- **Earlier counts of working dimensions left out those never read.** The check took its list from
  our own reader. Against the list SolidWorks keeps in the file, the eleven 2018 test files have 734
  sketch dimensions, of which 534 were read right, 87 with another value and 113 not at all. With
  the current state of each dimension read: 701, 12 and 21. This is reading only; how many can be
  changed in the converted model is counted separately. The same list covers 60 sketch dimensions
  in twelve small example parts, all read right before and after.
- Diameters: in a turned profile three distances to the axis are stored as twice what they measure,
  and name the axis by the place of its construction record. Two were missing and a third was given
  to another line, which made two more dimensions fail. They are now read as diameters. One part
  went from 5 to 9 of 9 dimensions, and no sketch of the 351 compared changed.
- Fresh conversions: the larger part's shape is verified with all eleven pictures, which also takes
  the hidden sketches. A part whose extrude ends at a sketch point went from 4 to 5 of 5.
- Still open in the larger part: 16 dimensions do nothing, 3 make the model fail and 3 are missing.
- The first public part's outline dimension that makes a fillet fail does so by its geometry. The
  cut's walls lie on the outline's walls, and both sketches are dimensioned from the origin only.
  A change of the outline by d leaves a strip of floor d wide beside the wall the 10 mm fillet
  rolls on. The kernel builds it up to a radius of 0.99 mm for d = 1, 3.99 for 4 and 9.89 for 9.9,
  and all of it from d = 10.1 if the edges are named after the cut. At the saved value the two walls
  are one face with one name, so the names written cannot serve both. What the original does
  there was not tried.
## 2026-12-22 — Rounds and chamfers on an imported body

- Problem: a round or chamfer on an imported body's own edges found no edges, so such a part kept its
  plain solid.
- Cause: the faces of an imported body come from no sketch curve, so the matching left them out, and
  an edge between two numbered faces was dropped as a seam, as it is on a sheet metal plate.
- Change: in both converters an import's numbered faces can be matched, and only an edge between a
  face and itself is a seam there. The face number in the record is not relied on: every edge of the
  body is a candidate and the saved solid decides.
- Result: 11 of 457 parts name such faces. Two of them are now delivered with their whole tree, none
  before. In both the surfaces lie within 0.0025 mm. In one all pictures match and 8 of 17 source
  dimensions fail the check. In the other both dimensions work, and one picture differs only in the
  hatching drawn on a cut section.
- The other nine still keep their solid. One of them takes 309 s instead of 23 s, because the search
  now gets past its first chamfer.

## 2026-12-22 — Saved solids that open without a volume

- Problem: two parts were searched for up to 319 s although nothing could match. SolidCraft opens
  their saved solid as loose surfaces, and a rebuilt solid never matches those.
- Change: such a search now stops at once and says why, in both converters. The two parts take 2
  and 4 s. A surface part whose tree deletes or splits bodies is still searched.
- Open, a fault of its own: both saved bodies are closed solids in the source, with every edge on two
  faces, and are written as one closed solid. SolidCraft refuses one face in the first (a cone, with
  an edge far off its surface) and two in the second, and then opens the whole body as
  surfaces. The writing of those faces has not been corrected.
- The second pass of the Python search now also admits a build that reaches past the part's box where
  a later round or chamfer can trim it. The Rust search already did.

## 2026-12-22 — A curve record read as a point

- Problem: some sketch points were read at the origin, with coordinates below 1e-300.
- Cause: a curve record gives its first end as a position in the sketch's point list. Position 30 is
  written `1E 00`, the mark a point's coordinates follow. The curve then replaced the point that has
  its number, and the curve itself was lost.
- Change: a record is a curve when, after `1E 00`, its second number (the flag) is 0 or 1, two zero
  bytes follow, and then a double of exactly 1 or -1, the curve's direction. In 104 files all records
  with such coordinates had this layout, and none of about 13,000 real points did.
- Result: 27 of 762 sketches in 116 files change, 12 of them in the 19 public parts, and each change
  comes from such a record. One public part that never matched is delivered with its whole tree.
- Its surfaces lie within 0.0025 mm of the original's. Its pictures differ only by sketch curves
  that stay visible. The dimension check fails: 23 of 57 source dimensions are missing, wrong, have
  no effect or stop the rebuild when changed.
- Open: this conversion takes 726 s. The matching design is built after 106 s, comparing it with the
  saved solid takes until 396 s, and what the rest goes to has not been measured.
- An older file of the same part built a solid with the right volume, but its centre of mass was
  0.07 mm off and it was refused. Three of its linear patterns were read with another direction or
  spacing than in the newer file. Solved on 2026-12-23, see above.
- Open: one of 119 files was not compared. Finding ellipse handles took over 70 s in one of its
  sketches, also without this change, because every pair of points is tried as an axis.

## 2026-12-22 — Dimensions named by record position

- Problem: on the public part with the fullest feature tree, 6 of 77 dimensions were
  missing, 19 made the model fail when changed and 6 did nothing. The profile sketch
  floated: its origin record was written as a loose point, so a change moved every
  point. One relation whose curve was not read was given to the next curve, where it
  happened to hold, and conflicted with four dimensions.
- Change: point handles are also read by record position where the sketch's own
  distances establish it, the stored value decides the direction of a mislabeled
  distance, points standing for outside geometry are fixed and the one at the origin
  is the origin, and a relation read at an outvoted curve number is left out.
  Python and Rust changed together and write the same sketches on the parts compared.
- Measured on that part: 62 of 77 dimensions respond (46 before), 7 make the model
  fail (19), 4 do nothing (6) and 3 are missing (6). One more is an angle stored as a
  distance, which also responds. `check_dimensions.py` refused it, and would have refused
  any angle, because SolidCraft reports angles in radians. It now converts them, and knows
  an angle kept as a distance by its two lines. Three generated models test this. The converted shape stays within 0.0025 mm and all eleven pictures match.
- One dimension that responded now makes a fillet fail. It places the outline from the
  origin. Before, the outline stayed and the holes moved instead. All 7 failures are the
  same fillet, whose edges lie where two separately dimensioned sketches meet. Whether
  the original also fails there was not checked.
- Unwritten dimensions in a second public part fell from 49 to 9 of 94, counted in the
  writer. Files saved by 2015 or earlier gained nothing: most of their unwritten
  dimensions are read without handles.
- Each of the second part's 126 dimensions was changed once, when 14 were still unwritten:
  95 respond, 13 do nothing, 4 fail and 14 are missing. There is no such count from
  before the change.
- The surfaces of that second part match within 0.0025 mm, but six of eleven pictures
  differ by up to 0.09%. The cause is two source sketches no feature uses, a circle and
  four lines, which SolidCraft draws over the part. Without them all eleven match. The source
  hides both, which is read since (see "Hidden sketches").
- The free movement left in the sketches of the 11 public 2018 parts fell from 3501 to
  3164 degrees, with no sketch in conflict. Two sketches have one or two more: each lost
  a relation that had been given to a line the file does not name. Most sketches are
  still free, chiefly because about half of the relations are read but not resolved.

## 2026-12-22 — Cuts up to the next face, and full rounds

- Regression, now fixed: since the "up to next" end condition is read, such a cut was only tried up
  to level faces. Where the next face is round or slanted no length fits, so a part that was
  delivered whole became a plain solid after the full search time. The search now also tries going
  all the way through, after the level faces; the saved solid still decides. The part is delivered
  whole again, with shape and dimensions verified, in 11 s (18 s before the regression).
- Of 457 parts, 35 extrusions in all have this end condition, and 11 fully read parts have one.
- Cuts up to a surface that is not found had the same fault: they were left out, where going all the
  way through, from one side or both, had matched before. A second part is delivered whole again.
- Fillet selections: in the saved solids kinds 40 and 74 are the end and side faces of the first
  extrusion only; every later boss or cut has 81 and 83. Shown on 103 public parts by geometry: 362 of
  371 extrusions have only flat faces square to their sketch under 40 and 81, and the other 9 are in
  one part whose sketch planes look misread. An earlier count of improved and worse fillets was made
  without this and is withdrawn. Counted again, against the release branch: 62 fillets and chamfers
  read better and 20 score lower. Of those, 14 are full rounds, which this cannot judge, and one is right
  by its geometry. The other 5 were in one part where one class number names both ends and fillet faces.
  Its fillet reads as before again, because another class already names the boss's side of that number.
  Its 4 chamfers run along the faces of a split that isn't read, so their edges have no use yet.
- Full round fillets have no size, only three lists of faces. Their edges are read from those, and
  the radius is half the distance between the edges. 30 of the 73 unread fillets in 20 parts are
  read this way, and 6 more parts are fully read. One of the six was rebuilt with its whole tree by
  the Python search; its shape check has not been run. The others stop at other features.
- Open: the radius is a number, so it does not follow a changed width.

## 2026-12-22 — Where the rebuild search spent its time

- Problem: most public parts with every feature read used the whole search time and still
  kept their plain solid. One spent 307 s on four partial builds.
- Cause: a rebuild that stops at an early feature rules out every plane choice for the sketches
  after it. Those are billions, and they were passed over one at a time. Both searches now step
  over them together.
- A profile that does not close fails the same way whatever is built before it. The search now
  tries each way of drawing it once and then gives up. It used to try again on each earlier choice.
- A part whose first bosses are moved by a later body move was refused for lying outside the
  part's box. The box is now checked only after the last move.
- When extrusions share a sketch, a copy of the sketch is written inside the second one's record.
  Its bytes were taken to end there, so the end points of its depth were not read. They are now,
  and each extrusion starts at its own height.
- Result on the 19 public parts: the one part delivered before is delivered with the same design.
  A second one is delivered with its whole tree, but slowly, and the earlier build's run of it
  was stopped before it ended, so this is no measured gain. Four that gave up only when the time
  ran out, or after 33 s, now do so in 10 to 20 s. Two go further than before and stop later or
  build whole designs that do not match.
- The second part's surfaces lie within 0.0025 mm of the original's. Its pictures differ only by
  a sketch no feature uses, which stays visible. In both delivered parts many source dimensions
  are missing or break a later fillet when changed.
- On 62 other parts with a 60 s search, before and after give the same designs: 13 with a feature
  tree, 45 as a plain solid, 4 without a result. No part got much slower.
- Open: one part records extrusions whose first end point lies on another sketch's curves than
  the one they are given, so two sketches or their uses are read the wrong way round. That end
  point lies on the given sketch's curves in 55 of the 59 extrusions it could be tested on. In
  several 2012 files profiles are read with gaps. Rounds on the copied faces of a mirror are not
  found.

## 2026-12-21 — Ribs read from their records

- Problem: a rib was left undecoded, which stopped the rebuild search of any part with one. The
  earlier rib code took the wall from the saved solid.
- Change: `ribs.py` and `ribs.rs` read the thickness, the sketch and the side of it the wall lies on
  from the rib's record. The writer puts the rib on its own sketch. A one-sided wall moves that
  sketch by half the thickness parameter, because SolidCraft's rib is always midway. The code that
  took the wall from the saved solid is removed. A body before a rib is no longer dropped as too
  small for the part.
- Result: the one public part with a rib reads it alike in Python and Rust. With the part's first
  extrusion set by hand to its two-way depth, all four faces of the rebuilt rib lie on the saved
  solid's planes. The complete part does not rebuild yet: that extrusion is read as one-way.
- Generated brackets with the wall midway and on either side give the expected volume and wall
  positions, before and after a thickness change.
- Checked on 13 other parts with 30 ribs: 19 are read, and all 19 lie on the right side against the
  saved solid. One of them is a wall beside its line in the sketch plane, which is written on lines
  set over by half the thickness. Still unread: drafted ribs. Ribs drawn as several separate
  lines are now read and written as one wall for each line; generated ones build with the right
  volume, but no part with one has been rebuilt yet.
- A rib whose record holds a copy of its sketch is now read, in Python and Rust. In the one design
  that has it the thickness equals the one in KeyWords and lies midway on the one line the copy
  selects. The saved solid has no flat walls there, so it neither confirms nor refutes the reading.

## 2026-12-21 — Independent checks on the delivery audit

- Problem: the delivery audit accepted some models that were wrong and refused
  a right one, so its pass counts could not be relied on.
- `plugin/tools/tester_cases.py` generates 24 small models (7 right, 17 wrong)
  and runs any version of a delivery check on them unchanged. The audit in its
  present form handles 14 correctly. It accepts a feature moved 0.05 mm on a
  1000 mm plate, a small hole that stops short, dimensions that drive only a
  spare circle, an unlinked or wrongly valued depth, a locked dimension and an
  import the summary claims the source had. It refuses a right two-body part
  and gives no verdict on one with a moved body.
- `check_dimensions.py` changes each source dimension and requires the solid to
  follow. On one public part that keeps 58 of 64 sketch dimensions, 46 of all 77
  sketch and feature dimensions respond, 19 make the model fail, 6 are missing
  and 6 do nothing. Most of the failures are a fillet losing its edges.
- `check_shape.py` measures the distance between both surfaces in millimetres and
  compares eleven pictures from fixed cameras. It handles all 15 shape cases
  correctly and verifies the same public part to 0.0025 mm.
- Python and Rust write different saved-solid STEP for 8 of 11 public parts. Of
  the seven compared by surface, four agree within 0.01 mm. Two differ on blend
  faces by about 0.3 and 0.7 mm³ in total. One opens as loose surfaces from
  either writer, so no shape check against it can establish a pass.
- The comparison tools that named Windows programs now also run on Linux.
## 2026-12-22 — Hole Wizard slots and holes placed by their profile

- Slots were recognised by name, and only in the plugin; the Python reader wrote round holes.
  Both now use the slot flag and length in the hole's record. Slots are rare here: 4 of 167 Hole
  Wizard features, in 4 of 457 parts, three of them saves of one design. One slot could be
  checked against the saved solid, and its end walls agree.
- Built in SolidCraft from synthetic records, two slots remove exactly the expected volume.
- 14 holes were drilled in the wrong place or direction because their placement sketch gave no
  plane or was not read. They now use the frame of the hole's profile sketch. Of 155 holes
  checked for position and direction, 129 matched a wall of the saved solid before. After, 143 of
  the remaining 151 do (the other 4 are the slots), and none that matched before was lost.
- Of the 8 that don't match, four sit before a recorded body move that explains the difference.
  Two are one hole of a public part in two saves. It counted as right when only the points flagged
  2 were tried. The record marks eleven points as placed; the eleventh, flagged 3, lies on the axis
  of a 52 mm bore, so it cuts nothing and leaves no wall to match. Leaving out points flagged 3
  would be wrong: 110 of the 112 placed points with that flag have a wall of the hole's size, and
  the other two are this point.
- A 3D placement sketch placed this way keeps its lines and the dimensions that were read. One that
  wasn't read is named in the sketch's placement and doesn't stop the part from being built.
- Open: seven holes with several 3D points on a curved face stay unread, since only the first
  one's direction is recorded in the frame used here. A slot's length and width are not yet
  dimensions of its sketch. No complete part became a verified match from these changes.

## 2026-12-21 — Hole Wizard placement

- Problem: of the 57 Hole Wizard holes read from the 11 public NIST SolidWorks 2018
  parts, 38 had points matching the hole walls tagged in the saved solid. Ten of the
  others used an outside reference's plane or could not tell hole points from
  construction points. Blind counterbores lost their drill point, a loss of 136 mm³
  for a 12 mm hole at 118°.
- Change: a hole's placement sketch uses the last plane reference in its records, and
  the points its records mark as placed are tried first. A placed point at the sketch
  origin is drilled with the others. Counterbores and countersinks carry the tip angle.
  Python and Rust changed together. The findings are in the clean-room notes.
- Rust alone skipped placement sketches with no dimensions, which KeyWords lists as
  plain sketches, and drilled at the hole's profile sketch instead: six holes in two
  parts. It now takes such a sketch where its record comes right after a hole.
- Measured: 48 of 57 holes now have points matching the saved walls. Each of the 54
  holes with a placement sketch was also written by the normal writer into a plain
  block and built by SolidCraft, using only the first candidate plane and points. The
  walls agreed both ways in radius, axis and position for 49 of 54, against 39 before.
  Wall lengths were not required to agree, as a part's own faces cut its holes short.
- Open: three holes have no placement sketch read (each beside an unread 3D sketch).
  In one part all six holes, like its first extrude, are offset or turned from the
  saved solid as a whole, so its base frame needs work before its holes can be judged.
  In two holes the extra walls lie on an axis another feature has already cut.
- These are measurements of the holes alone, not of finished parts.
## 2026-12-21 — 3D sketches read from their entity records

- Both readers decode a 3D sketch's points, lines, arcs, reference planes,
  relations and dimensions. All seven 3D sketches in the 11 public parts are
  read. One had been taken for an empty planar sketch and one for three
  reference points.
- Hole Wizard holes placed by a 3D sketch use the recorded plane and keep their
  placement dimensions. Seven placed holes in a public part have the axes,
  diameters and counterbores of the saved faces. Six remove no material when
  drilled into the saved solid. The seventh meets another wall when drilled
  into its own opening, so that opening was plugged first: drilling it again
  gave back the saved volume and face count. Moving the other six by 1 mm
  removes material. Changing each of the six placement dimensions moves the holes.
- Free 3D points and lines open and solve in SolidCraft as an editable 3D
  sketch, with distances between points and to the model's planes.
- Hole Wizard names containing `/` were rejected, dropping the feature and
  shifting pattern sources. Six public parts each regain a hole. Two rebuilds
  now get as far as a fillet where they stopped at a hole or a cut before.
- No public part gained an editable delivery. The part with the hole placements
  has one unread feature left, a rib.
- Python and Rust feature output agrees on nine of the 11 parts. The other two
  already differed, mostly in the placement sketches of holes on planar faces.
- Open: drawn 3D arcs and splines, geometric relations of free 3D sketches, and
  Move/Copy Body features, whose names also contain `/` and which are still
  dropped without a report.
## 2026-12-21 — What mirrors and patterns copy, and where

- All 22 patterns of the eleven public parts now have their source features, exact spacing and
  direction or axis read. Before, 17 had no source, because a hole with a slash in its name was
  missing from the tree, and five named the wrong features. The five mirrors kept their planes
  and sources.
- The search dropped a way to place copies as a repeat of another when the two centres of mass
  lay within 0.1 % of the part's size. A small hole on a large plate moves it far less, so a
  circular pattern kept the wrong way round. Copies are now compared exactly. **The same
  tolerance still applies to the other features' alternatives.**
- A pattern of a pattern repeats the original with its copies. One hole was missing before.
- With rounds, drafts and undecoded features left out, and with the Hole Wizard placement work
  added, the two parts with most patterns build 29 of 30 and 21 of 21 steps. No cylinder of the
  rebuilt solids lies where the original has none. This is a measurement, not a verified rebuild:
  no part with a pattern matches in full yet. One then stops in the search for fillet edges,
  which can run past the search's own time limit.
- Not confirmed by public parts: which way round a circular pattern goes from its record (one
  example, taken from the part's edges instead), a mirror of a pattern, curve-driven patterns,
  left-out copies, and files saved by other versions.
## 2026-12-21 — Fillet and chamfer selections

- Selections were followed from the saved references to the rebuilt body on the 11
  public NIST parts. Three causes stopped them, all fixed in both converters: end faces
  told from sides one selection at a time (four parts), an edge split in two and named
  `A|B~1`, `A|B~2` by SolidCraft, and a round cut into pieces (`blend(A|B)#[…]`).
- One part went from two of its seven fillets and chamfers building to all seven, each with
  every selected edge. It does not match yet: an earlier hole choice removes too much.
  The part that matched before still matches.
- A 1% change to a sketch dimension can still fail a later fillet when the first sketch
  isn't tied to the origin: the profile slides against a later cut whose wall was flush
  with it. Pinning the sketch in a scratch copy cured 15 of 19 such failures. The missing
  relation belongs to the sketch reader.
- A fillet can list its own faces before its edges, each with the four faces around it. Those
  borders were read as edges, which gave edges lying across the selected ones or far too many.
  Lists are now told apart by their header (four references for an edge, more for a face).
  Nine fillets in five of the 11 parts changed. In one part all nine fillets then built on the
  first try with every selected edge, in a combination with the hole and 3D sketch work.
- Where the names fit several places, the edges the finished part no longer has are tried
  first. In the part above this moved one fillet from the wrong corners to the right ones,
  confirmed by the material missing on each side against the saved solid.
- Both searches give up a partial rebuild that holds less material than the part once only
  cuts are left. This is not applied where a later feature might add material.
- Later the same day: a placement plane recorded as a rotation and a translation is read
  in its own axes first, and a hole numbered as a cosmetic thread is a hole where KeyWords
  lists it so. The walls still agree for 49 of 54. Four public NIST parts from the 2017
  MTC assembly were added to the check: all six round holes with a placement sketch
  match. Its two Hole Wizard slots are still written as round holes, and four of its
  holes and slots have no placement sketch read. One of those parts crashed the plugin,
  which is fixed.

## 2026-12-21 — Random delivery audit

- A seeded selection of 22 parts and four assemblies was checked in the actual
  SolidCraft host using a freshly built plugin. Ten parts initially passed the
  editable-tree, linked-dimension and two-way shape checks. Three matched shape
  with missing dimensions, two had partial timelines, six delivered imported
  geometry only, and one was not recognized by the host.
- The assembly comparison exposed three moved occurrences in one host delivery.
  The host now uses source-local joint frames when it cannot verify face-driven
  motion. The checked placements and visibility agree with the saved tree.
  Component shape checks produced eight Boolean matches and two face matches.
  Some mate names and joint behavior remain unresolved.
- A unique stored point-line attachment raised one shape-matched result from
  four of eight linked dimensions to eight of eight. The final selection had
  eleven fully verified editable parts, two shape matches with incomplete
  dimensions, two partial timelines, six imported-only results and one
  unrecognized input. All ten previously verified parts retained their linked
  dimensions and passed the two-way shape check. The four assembly graphs,
  placements and visibility matched. Eight of ten component shape checks had
  Boolean evidence and two had face-only evidence. Joint behavior remains open.
- Eight supplied public parts also passed the strict host delivery check. The
  paired reader/writer scan covered 393 inputs. Both revisions read 361, rejected
  30 as unreadable and timed out on two. One additional parallel timeout
  completed on an isolated retry with the same mismatch as before. The final
  comparison found no lost agreements, one gained agreement and no changed
  existing mismatches.
- A separate reciprocal arc-centre check matched the reference shape with eight
  of thirteen dimensions linked. In the eight-dimension result, a guarded
  orthogonal circle-centre rule recovered two dimensions before the attachment
  recovery linked the remaining two. The straight-line region candidate
  preserves source dimension targets, while the
  automatic search can still stop before selecting the matching region.
- The Python reader now uses the same radius-line and adjacent-arc ranking as
  Rust. The integrated Python suite passed 528 pytest cases with 29 skipped.
  Unittest ran 317 cases with 29 skipped. Native Python checks of eight supplied
  parts produced seven two-way Boolean matches and one face-only match. The
  Rust core passed 289 tests, the
  plugin passed four regular tests, and its SolidCraft Boolean test passed.
  The publication privacy scan passed. The WASM build completed successfully.

## 2026-12-21 — Integrated delivery verification

- Eight supplied public parts passed the strict native and SolidCraft host delivery
  audits, with all 47 decoded sketch dimensions linked. The PR baseline passed seven.
  The supplied up-to-next regression case retained 21 of 21 dimensions.
- The checked assembly's delivered document, including its two placements, matched
  the previous host output. It still had no editable joints.
- A 19-part reference comparison at a 30-second search budget retained one geometry
  match with 58 of 64 dimensions and 18 imported-only results. The comparison found
  no lost verified deliveries. The bounded results do not establish full conversion.
- Python now mirrors the Rust reader's guarded equal-circle and exchanged-centre
  recovery. Two previously disagreeing comparisons now agree. Both versions still
  failed to find a full rebuild for those cases within the separate 30-second search.
- Across 393 public inputs, feature agreement rose from 341 to 344 and default
  design agreement from 298 to 301. No previously agreeing comparison was lost.
  The candidate completed 361 inputs, rejected 30 and timed out on two. Six
  existing design mismatches changed and remain unresolved. Parity alone does
  not establish a geometry match.
- The Python suite passed 508 tests with 29 skipped. Unittest ran 311 tests with
  29 skipped. The Rust release suite passed 295 tests, and the separately run
  host boolean test passed. The WASM build passed with the existing configurable
  fuel and memory warnings during plugin validation.

## 2026-12-21 — Regression evidence

- The delivery comparison now checks the identities of decoded and linked sketch
  dimensions for every geometry-verified result. Equal status labels can no
  longer hide a lost dimension. Reports without dimension identities remain
  unverified until both revisions are audited again.

## 2026-12-20 — Delivery regression checks

- The host clock returns whole Unix seconds. Search uses elapsed seconds when the
  clock is available and an evaluation-count fallback when permission is absent.
  Host calls are checked before and after execution. A single synchronous host
  call requires host-side interruption support if it stalls.
- Both searches prefer the recorded symmetric span for equal, opposing blind
  extrusion depths. The other candidates remain available.
- Capture each revision's `compare_delivered.py --jsonl report.jsonl` output and
  pass the two reports to `compare_delivery_regressions.py baseline.jsonl
  candidate.jsonl`. A lost editable delivery, lost geometry, missing result or
  unverified result makes the comparison fail. A successful plugin smoke test
  alone does not establish an editable delivery.

## 2026-12-20 — Delivered geometry and sketch boundaries

- The delivered-tree audit checks source profile links and linked sketch dimensions.
  It requires two-way volume differences to mark an editable delivery verified.
  Face-only evidence is reported separately. The host stages temporary two-way
  boolean cuts for solids and uses face measurements for open shells.
- Both searches try keeping dimensional constraints when geometric relations prevent
  a matching rebuild. Import reports list decoded dimensions that do not drive the
  delivered sketches. Radius constraints driven by diameter parameters count as linked.
- Both converters recheck the placed design before returning its feature tree.
- The delivered-tree audit now checks that source features and their profile sketches
  are present in the output timeline. It compares the delivered shape with the saved
  solid and reports imported-only results separately. Reader and writer parity alone
  cannot establish a successful conversion.
- Both readers continue a sketch across embedded bitmap annotations. The bitmap stays
  in the source tree as an annotation and does not consume the sketch's next feature.
- Both searches try bounded alternatives for conflicting straight-side construction
  flags, nested contours and unique axis-closed revolution profiles. The original
  readings remain available and every accepted candidate still requires shape evidence.
- Both writers represent a spindle torus with a rational surface. A sampled surface
  can distort the saved-solid reference enough to reject a correct rebuild. Synthetic
  tests check the rational surface after rotation and translation.
- The plugin declares file selection for both parts and assemblies. Assembly placements
  and editable mates need separate verification in the delivered document.

## 2026-12-20 — Sketch and face recovery

- Both writers bind a corroborated external-origin coincidence to the fixed origin.
  They remove unused circle-radius records while retaining points referenced by curves
  and constraints. Synthetic tests cover retained points and ambiguous origins.
- Both readers decode checked cubic spline records using chord-length interpolation
  and explicit knots. The writers share endpoints with adjacent curves and remove
  unused interpolation samples from the sketch. Unsupported layouts remain reported.
- Both searches try individual disks in concentric-only sketches without saved contour
  selections. Existing candidates remain available for mixed and ambiguous profiles.
- Both verifiers compare plane normals and cylinder and torus axes in either
  orientation. Direction comparisons use a dimensionless tolerance and check that
  the vectors are nearly unit length. Cone axes and face positions remain significant.
- Both readers retain explicitly named extrusion end faces and recorded feature box
  centers. Search prefers matching source faces and uses the center to order planes
  and directions for the first one-way blind extrusion. Other candidates remain
  available.
- Both searches also try bounded pairs of parallel start and end planes from the
  rebuilt prefix for a named extrusion end. The shape check remains authoritative.
- A recorded prefix box can extend past the final box while later features can
  trim it. Both searches require a corroborated first extrusion and matching
  prefix center before allowing this intermediate candidate.
- Both searches prefer a directly recorded sketch face for an extrusion with a
  named end when the first blind extrusion corroborates the sketch plane.
  Inferred offset frames remain available as alternatives.
- Both assembly readers use saved topology and component placement to recover
  unambiguous planar and concentric cylindrical mates. Face and circular-edge
  references are checked against the component geometry before creating joints.
  External paths must identify a unique placed component. A renamed component is
  accepted only when its saved headers and history corroborate the old and current
  paths. Unsupported or ambiguous references remain in the report.

## 2026-12-20 — Shape verification integration

- Integrated the directed-difference and volume checks from PR #18 and
  mirrored them in Python. The original commits retain their authorship.
  Direct shape checks also reject inconsistent volumes.
- Face-only inspection retains its existing metric tolerance and cannot
  establish the Boolean volume bound. A trial with much tighter coordinate
  matching increased one host run from about 21 seconds to over six minutes.
  That trial was stopped and the tighter face tolerance was withdrawn.
- Further face-only evidence is needed before changing that tolerance. Record
  the limitation when comparing native and host conversion results.
- The combined checks passed 401 pytest cases with 29 skipped, 224 Rust
  release tests and all nine SolidCraft host smoke cases. The release WASM
  built and plugin validation passed with configurable resource-limit warnings.
  The full-part corpus has yet to be compared under the new gate.

## 2026-12-20 — Open split chains and verification limits

- Both converters retain a complete, directly referenced open chain of straight
  sketch lines as a split tool. Branches, crossings, closed loops and incomplete
  geometry remain unresolved. Python and Rust agreed on all 31 checked split
  records across nine public inputs.
- Three transformed synthetic SolidCraft 0.68.0 checks produced the expected
  1,650 and 2,350 mm³ pieces. An earlier sheet operation blocked the checked
  full-part rebuild, so a conversion-rate gain for this split case remains unverified.
- The paired 22-part comparison for the dimension-recovery batch retained 16
  matches, with no observed gains or losses and one timed-out pair. Five affected
  full-part checks produced no new matches. The sketch dimension gains are
  recorded separately below.

## 2026-12-20 — Corroborated raw point dimensions

- After ordinary dimension resolution, raw point positions can recover a pair
  when at least three distinct stored pairs and two measures agree with the
  recorded geometry. Pairs involving two arc endpoints remain unresolved because
  the solver can change the arc branches. Both writers use the same rule.
- Across 356 readable public inputs, Python delivered 2,788 of 3,579 dimensions,
  up from 2,774. Rust delivered 2,775, up from 2,761. All 14 added assignments
  matched between implementations. Neither implementation lost or changed an
  existing assignment. Two partial sketches became full in each implementation.
  Existing differences between the implementations remain open.
- Six affected closed sketches rebuilt as isolated SolidCraft 0.68.0 extrusions
  with matching geometry against their baseline. One affected open sketch
  solved with valid wires and had no closed profile to compare. Full-part
  equivalence remains unverified for this batch.
- Python passed 395 tests with 29 skipped. The Rust release library passed 201
  tests. The public privacy check passed.

## 2026-12-20 — Face frames and joined caps

- Complete face-plane records confirmed the column-oriented frame against the
  stored normal and inverse translation in 140 public records. Both readers
  prefer the corroborated frame and retain the previous candidates. Three
  checked sketch profiles rebuilt as isolated SolidCraft extrusions. Their
  mean distances to reference edges fell from 34.91, 41.08 and 36.18 mm to
  1.93, 1.95 and 0.69 mm respectively. Full-part equivalence remains unverified.
- Joined-pad fillet selection now considers a retained coplanar cap when a
  single convex straight profile and a straight rebuilt edge establish the
  bounded alias. A synthetic joined-pad fillet rebuilt successfully.
- The paired public census delivered 2,774 of 3,579 dimensions, up from 2,748,
  and 12,298 geometric constraints, up from 12,280. Across 356 readable pairs,
  the dimension identity comparison found 26 gains, zero losses and zero
  changed existing assignments. Eleven affected sketches solved in SolidCraft.
  Three of four closed-profile comparisons matched in shape. The fourth had
  equal metrics and a different placement after the face-frame correction.
  Its full geometric equivalence remains unverified.
- Python passed 391 pytest cases with 29 skipped. The release Rust library
  passed 198 tests and the debug integration suites passed 12. The release
  WASM built and nine host cases passed. The paired 22-part rebuild retained
  16 matches with no observed gains or losses and one timeout. Plugin validation
  reported two resource-limit warnings.
- The public reader comparison retained 341 matches, 21 differences, 30 shared
  rejections and one timeout. Matching projections include inputs without a
  decoded tree. A public issue rebuild matched the reference metrics and exact
  face evidence. One of the two boolean differences could not be measured.
- The bounded design comparison attempted 393 public inputs and reported 299
  Python designs, 61 differences, 30 shared rejections and five unverified inputs.
  A paired baseline rerun of the 61 differences found 59 different in both
  versions and two timed out in both. Two first-difference details changed after
  dimension recovery. Design parity remains incomplete.
- Additional investigations of missing construction segments, external planes,
  sweep selection and class ownership found insufficient independent evidence
  for further generic changes. A raw point-position experiment was withheld
  after a SolidCraft sketch check produced a crossing outline.

## 2026-12-20 — Remaining pattern and fillet evidence

- Three no-spacing, two-instance pattern records contain a length, start and
  unit tangent that match a decoded straight sketch line. A synthetic oblique
  cut pattern passed SolidCraft comparison. The actual seed associations and
  full rebuilds remain unverified, so the experimental writer was withheld.
- A synthetic variable fillet built in both orientations. Measured interior
  radii in the checked reference differed from a linear transition. The
  source transition law remains open and the experimental writer was withheld.

## 2026-12-20 — Absolute sketch planes

- Both readers now recover the recorded model-space origin of a named plane
  when its adjacent absolute-plane record and inverse transform agree.
- Seven named frames changed in a ten-record public audit. The first-choice
  sketch frames in that subset were unchanged. A synthetic SolidCraft
  extrusion on a corrected frame passed the volume and bounding-box checks.
  Other derived and external plane references remain open.

## 2026-12-20 — Variable-fillet controls

- Both readers preserve complete ordered radius and centre controls for each
  selected face. Synthetic checks reject incomplete, repeated and non-finite
  records. A public-record comparison agreed on all twelve control pairs.
- A rolling-ball centre interpretation was explored using the saved surfaces.
  The point interpretation, rebuilt sharp-edge orientation and variable-fillet
  geometry remain unverified.

## 2026-12-20 — Priority 1 follow-up

- Recovered validated legacy curve dimension references and corroborated
  construction lines in both readers. A paired audit of 356 readable public
  inputs covered 1,834 sketches. Delivered dimensions rose from 2,748 to 2,774
  of 3,579 decoded dimensions, and written geometric constraints rose from
  12,280 to 12,298. No sketch lost either count. The number of fully delivered
  sketches remained 796. The audit measures sketch delivery, not full-part
  conversion. One input timed out and 36 could not be read in both versions.
- Retained additional face-frame orientations, bounded split-face and joined-pad
  edge candidates, and explicit straight curve-pattern references. A synthetic
  full-circle sweep rebuilt at the expected volume in SolidCraft.
- The release WASM passed nine host cases. Plugin validation reported no
  errors and warned that its requested fuel and memory exceed the host
  defaults. A public issue part opened with eight editable features and
  matched the reference metrics and exact face check. One boolean difference
  could not be measured.
- Python passed 387 tests with 29 skipped. The release Rust library suite
  passed 194 tests. The public reader comparison found 335 matching decoded
  inputs, 21 existing differences, six inputs with no decoded tree, 30
  rejected by both readers and one timeout. No completed matching input
  became different.
- The paired 22-part rebuild retained 16 matches with no gains or losses.
  One candidate timed out. The later class correction left the Python reader
  projection unchanged across all 22 inputs.

## 2026-12-20 — PR 17 integration and verification

- Aligned the Python reader and writer with the Rust implementations for supported
  sketch records, blends, sheet features, patterns, assembly placements and joints.
  The release remains 0.19.1. Rust remains the active plugin path.
- Rebuild acceptance uses position-sensitive geometry checks after the metric checks.
  The native evaluator checks both differences and uses exact face evidence when a
  boolean is unavailable. The checked point, plane, offset, opposing-depth, up-to-next
  and thin-cut layouts passed the host geometry checks.
- Deferred point insertion while resolving one-ended lines in modern sketch streams.
  This removes spurious endpoint candidates. Feature-name recovery also rejects paths
  and validates class and node tags. Synthetic tests cover both changes.
- The paired 22-part regression retained 16 matches, with zero lost matches and zero
  unverified pairs. Six parts remained unmatched on both runs. A successful process
  alone does not establish a geometric match.
- The release Rust suite passed 194 tests. The release WASM built, plugin validation
  reported no errors, and nine host cases passed. Python passed 364 pytest cases with
  29 skipped. Unittest ran 264 cases with 29 skipped.
- Across 393 public inputs, 336 feature projections agreed, 27 differed and 30 were
  rejected by both readers. The design comparison found 67 differences, with 30 inputs
  rejected by both readers. It compared STEP entity sequences and model structure.
  These results do not establish geometric equivalence for differing STEP payloads.
- A paired, time-bounded inventory resolved 328 reader differences and 173 design
  differences, with no new differences among completed pairs. One input exceeded the
  short limit in both versions. A longer check also confirmed an existing design
  difference. The remaining baseline checks exceeded the longer limit.
- Independent SolidCraft imports showed two close metric comparisons and one open
  shell for which the Rust output could not be measured. Both STEP outputs contain
  the same number of advanced faces in that case, with different edge counts.
  The cause and geometric equivalence remain unverified.

## 2026-12-20 — follow-up reader work

- Python now follows Rust for undimensioned through cuts with a retained default
  length and for plain sheet cuts carrying a sheet thickness reference. Named
  depths and thin extrusions outside a sheet model retain their existing handling.
- Python reuses an existing sketch edge for an attached line in either direction.
  Both readers check independent missing line pairs against the saved distances
  involving each pair, including distances to resolved lines. Synthetic tests cover
  the independent and contradictory cases.
- These changes improve reader agreement. The full solid remains the acceptance
  check for geometric conversion. The remaining sketch and design differences
  continue under F-038 and F-056.
- A paired inventory of 393 public inputs resolved six feature-projection
  differences and two design-projection differences relative to the PR 17 merge.
  No previously matching completed input became different. The feature comparison
  agreed on 341 inputs, differed on 21, was unreadable on 30 and had one timeout.
  The design projection agreed on 297 inputs, differed on 64, was unreadable on
  30 and had two timeouts. Design projection agreement checks structure and STEP
  entity sequences.
- Four affected undimensioned-cut cases did not establish a geometric match in
  the focused rebuild run. Three pairs included a timeout. Their full solids
  remain unverified pending longer or more targeted checks.
- The final paired 22-part regression retained 16 matches, with no lost or
  gained matches and no unverified pairs. Six parts remain unmatched.
- A local research review compared surface and offset end records from five
  public inputs, including two controls. Plane references resolved in the checked
  layouts. A single-face reference remains unresolved. The evidence does not
  establish a general face mapping or subtype meaning. Depth alone cannot
  identify an offset end's target, so no new fallback was added.

## Open verification

- Continue Python and Rust alignment with synthetic record and geometry tests.
- Investigate differing STEP shell edge topology and measurement failures.
- Verify source-face associations and full solids for surface ends, variable fillets
  and general Move Face operations. Retain the imported solid until the full gate passes.

## 2026-12-20 — Named plane origins, joined edges and curved splits

- Five public inputs contained named plane references whose axes and inverse
  translations confirmed an independently decoded origin. Six first-choice
  sketch frames changed. Twelve isolated SolidCraft 0.68.0 extrusions retained
  their volumes and shifted their bounds by the expected displacement.
  Bounded full-part searches found no new matches.
- A straight rebuilt edge can overlap a later joined pad even when its
  midpoint lies outside that pad. Both writers now clip against bounded planar
  sides and convex caps. A synthetic fillet matched an independently built
  reference using two-way SolidCraft shape differences.
- Both writers can pass a unique curved face of a rebuilt single body to a
  split. Two synthetic cylindrical cases produced the expected pieces.
  Earlier unresolved features blocked the checked public prefixes.
- Variable-fillet transition laws and the remaining ambiguous selections
  remain unverified. The corresponding roadmap entries stay open.

## 2026-12-20 — Split curves and edge endpoint evidence

- Both writers search individual nonconstruction arcs and circles as split
  tools. Synthetic SolidCraft splits produced the expected pieces. A straight
  pattern path now ignores construction geometry and requires one active line.
- When source endpoint faces distinguish edges with the same rebuilt face pair,
  both writers rank the corresponding existing edge candidates first. Synthetic
  fillet and chamfer builds passed two-way shape comparison and rejected the
  wrong segment. The candidate list remains available for verification.

- Distinct rebuilt edges now rank ahead of collapsed selections. A bounded
  SolidCraft host check recovered the complete editable tree after the earlier
  candidate exceeded its time limit. Two-way shape comparison against the
  baseline host output passed.
- A bounded public scan found endpoint references in 85 inputs. The checked
  default prefixes did not establish a full-part conversion gain.

## 2026-12-20 — Spatial point IDs and bounded rebuild reporting

- Spatial line flags now use corroborated point IDs when that numbering has
  stronger support than record positions. Twenty public windows yielded ten
  additional lines and no lost lines. A SolidCraft round trip preserved all
  seventeen wires in the changed sketch.
- General 3D arc centres and sweep directions remain unverified.
- The rebuild comparison now reports timed-out or unavailable checks as
  unverified and identifies inputs by their full paths. It continues to write
  its report when a worker fails. Synthetic tests cover duplicate filenames,
  timeouts and missing reference solids.

## 2026-12-20 — Feature parity and bounded rebuild comparison

- Rust previously guessed a cut for untyped extrusions whose names and
  classes did not identify a direction. Both readers now leave such records
  unresolved. Typed and independently class-backed cases remain tested.
- A complete named record retains its source ID as a TBD when the fixed
  prefix and bounded nonzero ID agree. Later fillet references can then
  be read in both languages. The unresolved operation still blocks a full
  editable rebuild.
- A paired 14-input SolidCraft comparison retained all seven baseline
  matches. Five inputs timed out in both runs and two lacked a measurable
  reference solid. No additional full-part matches were established.

## 2026-12-20 — Integrated verification

- The public reader comparison examined 393 inputs. Both versions completed
  360, rejected 30 as unreadable and timed out on three. Python/Rust feature
  projection agreement rose from 339 to 341 of the 360 completed inputs.
  Design projection agreement rose from 297 to 298. No completed match became
  a mismatch. One existing feature mismatch changed after retaining an
  unresolved extrusion identity, and three Python-only sketches remain.
- The Rust release suite passed 237 tests. Pytest passed 421 with 29 skipped,
  and unittest ran 295 with 29 skipped. The WASM build and plugin check passed.
  The plugin check reported the existing configurable fuel and memory warnings.
- All nine SolidCraft host cases passed. A bounded edge-selection check
  retained the complete editable tree and passed a shape comparison against
  the previous PR commit. The original collapsed-edge ordering exceeded the
  time limit and is no longer preferred.
- A paired rebuild comparison of 14 selected public inputs retained seven
  matches. Five pairs timed out and two lacked a measurable reference solid.
  No new complete match was established in that comparison.
- The 19-part NIST comparison on SolidCraft 0.68.0 retained one match and
  11 completed non-matches. Seven pairs timed out on both revisions at
  150 seconds. No completed pair gained or lost a match. The candidate ran
  with four workers, and one watchdog error was retried with two.


## 2026-12-21 — Straight tools and spline guards

- A synthetic regression exposed Rust selecting a straight pattern or split
  tool from a sketch that also contained a spline. The single-tool and
  straight-chain checks now match Python's rejection of that sketch.
- Pytest passed 509 with 29 skipped, unittest ran 311 with 29 skipped, and
  the Rust release suite passed 296 tests. The release WASM build passed.
- The actual SolidCraft host delivered all eight public issue parts as
  verified editable trees with 47 of 47 decoded dimensions linked. The paired
  19-part reference check retained one geometry match with incomplete
  dimensions and 18 imported-only results.
- The 393-input public parity scan retained 361 completed inputs, 30
  unreadable inputs and two timeouts. No completed agreement or existing
  mismatch changed. General spline tools and the other open Priority 1
  scopes still require separate verification.

## 2026-12-21 — Additional random host survey

- A further ten distinct parts were selected with a recorded local seed and checked
  through the freshly built plugin. One delivered an editable tree with a two-way
  shape match and all four decoded sketch dimensions linked. The other nine
  delivered imported geometry only. One of those retained a partial source summary.
- Two inputs had only imported or derived history according to the reader. Four
  had unresolved source features, including sketch planes, fillets and surface
  references. Three had readable histories but did not deliver a matching tree
  within the host search. A separate bounded native probe stopped at a cut in
  one case and found a volume mismatch in another. A third probe timed out.
- The survey provides no evidence of a general conversion rate. Full local
  evidence is retained privately. Further work needs feature-by-feature shape
  comparisons and independent verification of any proposed recovery rule.

## 2026-12-21 — Profile frames and grouped edge selections

- The two searches can retry a different recorded frame for a profile that has
  not been used by the preceding solid features. A synthetic SolidCraft comparison
  verifies the cut. Previously used profiles are left unchanged.
- Both readers retain a separately recorded group of fillet edges as a bounded
  fallback when it differs from the original selection. Four public comparisons
  preserved the prior designs. Three repeated timing comparisons found no
  systematic slowdown. No additional complete rebuild was demonstrated.
- The full Python suite passed 533 tests with 29 skipped. Unittest ran 320 with
  29 skipped. A Windows watchdog now reports a memory-limit breach even when the
  child exits during termination.
- The Rust core passed 292 library tests, the plugin passed four tests and its
  separately run host boolean test. The release WebAssembly build passed.
  The eight supplied public parts passed the actual SolidCraft host delivery
  audit with all 47 decoded sketch dimensions linked.
- Further investigations found a helical sweep whose reference imports as an
  open shell in SolidCraft and a case in which an earlier overlapping profile
  changes the later cut. Their full-shape results remain unverified.
- For crossing circular and straight contours, both searches can try the
  uniquely reference-supported disk first. The bounded check uses existing
  sketch geometry and preserves the other candidates. A checked prefix matches
  its reference, while the complete part remains unverified. Another checked
  tree needs independent contour selections and a start offset for successive
  features. Its full reconstruction remains mismatched.

### Helical sweeps and closed circular rims

- Both writers can try a helical sweep when a named path has a single circular
  section and the saved height, pitch and turn count agree. The search retains
  bounded direction and handedness alternatives. Synthetic comparisons against
  independently placed sections passed. The complete source reconstructions
  remain unverified, including one reference imported as an open shell.
- Closed reference rims can support the ordering of crossing circular profiles
  when the endpoints, antipodal midpoint and circumference agree. Missing or
  ambiguous evidence leaves the existing order in place. The final solid still
  has to pass the two-way shape comparison.

### Final Priority 1 integration checks

- Pytest passed 545 tests with 29 skipped. Unittest ran 325 tests with 29
  skipped. The Rust release run passed 299 library tests and 14 integration
  tests. Four plugin tests and the separately run host Boolean test passed.
  The release WebAssembly build passed.
- The actual SolidCraft host verified eight supplied public parts as editable
  trees, with all 47 decoded sketch dimensions linked.
- A paired 19-part NIST check against the recorded earlier baseline at a
  30-second search budget retained one
  Boolean-verified geometry with 58 of 64 decoded dimensions linked and 18
  solid-only fallbacks. Seven searches timed out internally on the same inputs
  in both revisions. No watchdog errors, delivery changes or dimension-identity
  changes were observed. Longer searches remain unverified.
- A second ten-part host survey retained the previous outcomes of one fully
  verified editable tree, one partial tree and eight solid-only deliveries.
  The linked dimension identities were unchanged. This sample does not
  establish a general conversion rate.
- Two assembly host deliveries matched their source structure, including all
  12 occurrence placements and geometry presence for seven part definitions.
  Neither source contained decoded mates. Component shapes were not checked
  by this assembly structure audit.
- The 393-input reader comparison recorded 346 agreements, 16 differences,
  30 shared rejections and one timeout. The writer comparison recorded 239
  matching default designs, 63 inputs with no design on either side, 58
  differences, 30 shared rejections and three timeouts. Agreement alone does not
  establish a geometric match. The timed-out inputs remain unverified.
- A targeted comparison with the previous PR head found all 16 reader
  differences already present. Of 58 writer differences, 57 were already
  present and one check timed out at the previous head. The 63 mutually absent
  designs were also absent in the previous Python writer. No measured prior
  agreement became a difference.

## 2026-12-21 — Neutral-plane drafts read from their record

- Problem: none of the 11 drafts in the public NIST parts was read. The reader marked
  them unresolved before trying the selection reading, which also could not give the
  neutral plane or direction and had to try combinations.
- Change: both readers take the neutral plane, direction, count and a point on each face
  from the record (layout in clean-room.md). The search tries that one draft first.
- Result: 11 of 11 are read. Two were rebuilt: a one-face 12.5 degree draft and an
  eight-face 2 degree draft. Their nine drafted planes agree with the saved solid's in
  both directions to below 1e-12 mm, and changing either angle changes the solid.
- The one-face draft was rebuilt on a prefix with a wrong cut placement excluded by the
  measuring script. The other nine drafts have not been rebuilt.
- No complete part with a draft matches yet. In the part whose only unread feature was
  its draft, the search now runs and uses its whole time budget (300 s; it was skipped
  before, 3 s). The draft step takes about 1 s of it. An earlier cut is accepted with a
  start offset before the opposite direction is tried, and an earlier boss is misplaced.
- A part without drafts converted in 41.7 s, against 41.9 s before, with the same result.
## 2026-12-21 — Saved solid: closed fillets and the two writers

- One of the 11 public NIST parts opened in SolidCraft 0.68.0 as loose surfaces from
  both writers, with 4 of its 488 faces refused. All four are fillets round a closed edge
  that were built with a slice missing. It now opens as a closed solid from both, and the two
  volumes differ by less than 0.0001 mm³ in 47.1 million.
- The volume is the converter's own result. No independent figure for the part was available
  to check it against; what was checked is that every edge lies on the faces it bounds,
  within 0.0009 mm.
- Where the two writers disagreed on fillet faces, on one part the Python edges lay up to
  0.25 mm off the fillets they bound, against 0.0005 mm in Rust. Python now moves its edges onto
  their surfaces the same way. On another part the two solids have the same volume, and the
  0.02 mm between them comes from the meshes they are measured by.
- Comparing the two solids by surface found a 0.3 mm hook at the end of two fillet edges, in both
  writers, where two surfaces graze each other. It is fixed in both, and that part now passes
  SolidCraft's check with no failed test (it had several before).
- All 11 open as closed solids from both writers. SolidCraft's check still lists failed tests on
  two: edges up to 0.0009 mm off a fillet whose supports change curvature abruptly, and four
  surfaces whose control points double back, which were there before.

## 2026-12-23: the 300 s limit and quicker comparison

- Four parts ran 345 to 386 s in the plugin on SolidCraft 0.69.1. In one, comparing a right rebuild with the
  part took SolidCraft over 200 s, and it gave no answer. That part now arrives as a tree after 136 s. In the
  other three the search went on writing designs after its time was up; they now end at 304 to 307 s, measured
  before the last seconds were trimmed as well.
- The comparison by faces and edges was checked on generated right and wrong solids and on that one part. A
  boolean comparison that starts late can still run past the limit, where faces or edges don't pair up.

## 2026-12-25: issue #20, a fillet with one unnamed face

- One of 22 edges' face numbers names a face that no reader finds (6 edges mention it, 2 of them as
  a side). Accepting edges with all four faces known left too few (16). Now an unknown face at an
  edge's end is stood in for by a side, and only the 2 edges with it as a side are dropped. The
  plugin then reads every feature. The rebuild still does not finish: the delivery is the imported
  solid. Both converters.
- Checked: Python reads of 387 public sample parts are unchanged, round for round. Rust library
  tests 487 pass; 438 Python tests run, 29 skipped. One test fails in each language on the SolidCraft
  nightly: the hair-smaller fillet workaround is no longer needed there.

## 2026-12-25: issue #20, why the fully read part did not rebuild

- A cut recorded before its own sketch was given the previous sketch. KeyWords names the sketch;
  it is now used and moved ahead of the cut. Among public sample parts one changes (three gussets).
- An open profile's last side carried the construction flag although the part has a face on it. The
  rebuild now also tries it as drawn; the volume comparison decides. The second cut then matches.
- Still not rebuilt: two rounds of the same radius share a face narrower than twice the radius, and
  SolidCraft refuses the second ("larger than the faces beside its edges allow"). One fillet of
  both edges builds but removes far too much. Not worked around.

## Chamfer edges from the chamfer's own faces

- Problem: a part with several chamfers on sides named by number built with some on the wrong
  edges; later cuts then failed and the search ran out of time.
- Found: each chamfer's faces in the stored solid carry its feature id, so the edge each was made
  on follows from the face (it runs along the face's plane, with the face's corners one setback
  away). The record can also keep naming an edge that a later chamfer took.
- Changed: edge sets and chamfer directions are ranked and filtered by those faces, in both
  readers' searches. Ranking the recorded candidates alone did not help: the true edge was not
  among them.

## 2026-12-28: sketch lettering and dimension gate

- Rebased the lettering reader and dimension-check changes on the current 0.19.3 main commit.
  The official SolidCraft 0.76.0 CLI archive and executable hashes match the downloaded release
  manifest, and the local verification checkout is at the release tag.
- The focused Python checks passed 75 tests. The Rust release suite passed 551 unit tests and
  28 integration tests. On three public lettering controls, both readers returned the same
  saved contours. Their two reader differences are unchanged from the parent revision and are
  unrelated to lettering.
- Stored lettering placement is still not established in the owning sketch on the public
  controls. No part has gained a verified editable delivery; shape and dimensions remain the
  acceptance gates. The next failure cause has not been investigated.
- The dimension checker now accepts a distance to a loose sketch point only when the delivered
  constraint links the same point pair and the point distance follows the parameter change.
  `sketch_only` verifies that dimension's effect in the sketch; it does not establish solid
  shape agreement.

## 2026-12-28: saved-solid-gated text placement

- Added matching placement gates and frozen native text links to the Python and Rust design writers.
  Every stored contour endpoint must match a saved-solid vertex, and equivalent frames collapse to
  one placement. The batch verifier accepts saved-solid vertices as optional input. Missing
  endpoints, multiple placements and non-positive text heights keep fallback.
- A SolidCraft 0.76.0 host check rejected the fitted spline approximation with `Bad CurveCusp`.
  Writing the stored samples as linked line segments allowed the text-only extrusion to rebuild.
- The complete random-part checks still do not reach geometry or dimension comparison: the accepted
  text placement has a separate unread sketch in its feature tree; another text record has a
  non-positive height sentinel and an unresolved 3D sketch. No complete part gained a verified
  editable delivery. A third text case has no exact saved-solid placement, so it remains fallback.

## 2026-12-28: random-set dimension failures on SolidCraft 0.76.0

- Rechecked the current candidate deliveries with the official SolidCraft 0.76.0 CLI. Three shape-matching trees
  now pass every dimension that drives their delivered shape. Two earlier dimension failures were only dimensions
  with no solid effect; the other dimensions responded, or were references/hidden dimensions. The isolated loose-point
  distance now passes as `sketch_only` after confirming the delivered point pair moves with its parameter.
- Two other shape-matching trees remain dimension-incomplete. One still has five edit failures after the audit now
  tries small changes: downstream fillet edge references disappear after some sketch edits, and other edits flip a
  sketch. The other now has one failure: a second angle responds to a 0.001 degree change and moves the solid, while
  another angle still conflicts with the sketch constraints. These are reproduced failures; no generic converter
  change is supported by the evidence yet.
- This was a targeted pass over the available partial random-set results, not a complete 200-part rerun. No converter
  code changed, and no new part gains beyond the three confirmed complete cases are claimed.
- Verification after the audit change: the full Python suite passed 952 tests with 29 skipped, and the Rust release
  suite passed.

## 2026-12-28: saved lettering placement in the converter

- The readers retained text contours but left their sketches blocked, and the Rust writer did not receive
  the saved solid's vertices. The converter now promotes a text sketch only when one source frame matches
  every stored endpoint and no other sketch problem remains. The writer keeps the matching frame and
  stores the sampled outline on a frozen text link.
- A focused corpus check confirmed one previously blocked text sketch could be placed. Two other cases
  remained unresolved because of placement or missing size data. Other feature blockers remain, so this
  does not establish a complete part conversion. The full shape and dimension checks remain required.
- Synthetic Python lettering tests passed 7 cases. The two focused Rust promotion tests passed before
  the final frame-pinning regression was added. Recheck that regression in the integration suite.

## 2026-12-28: completed baseline and integrated checks

- The frozen 200-part run completed with 120 fully verified deliveries, compared with 119 in the historical run. There was one gain and no losses. Rechecking the same delivery with the earlier dimension checker showed that gain came from the checker change.
- The remaining results comprise 71 solid fallbacks, seven trees with dimension failures, one tree with a shape failure and one timeout. Solid fallbacks do not count as editable conversions.
- The integration includes bounded tangent line/circle profile candidates and clears stale saved-text placement after an ambiguous match. Python passed 960 tests with 29 skips. Rust passed 557 unit tests and the WebAssembly component built successfully. Focused delivery checks are in progress.
- A separate upstream investigation reproduced a STEP pcurve error within a short knot span. A generic retracking change passed focused upstream tests and a real import check. Review against current upstream is in progress. The official release remains the verification baseline.

Focused checks on the integrated package have verified the tangent-profile and parallel-angle cases with both shape and dimensions. A dimension-only audit improvement and remaining feature-reference failures are being reviewed separately. These focused checks do not establish the full-corpus result.
