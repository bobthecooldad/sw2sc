# Changelog

Versions follow [semantic versioning](https://semver.org). The version is in `VERSION`.
Each release has a survey log in `logs/survey-<version>.md`.

## [Unreleased]

- Leave a shell unsupported when its record names no opening face.
- Read picked sketch regions with a side the sketch has no curve for, from the box each region's
  record keeps: 10 more extrudes on the test parts are read. A curve recorded twice is read too.
- Place each sketch by the transform it keeps, so sketches on the Top plane and turned planes no
  longer come out on the Front plane. Checked shapes that match without the saved solid rose from
  21 to 36 on the test parts.
- A part converts from what its file records alone. The saved solid no longer chooses between
  readings, corrects sketches, recognises sheet metal, colours faces or stands in when the tree
  fails: it is for checking afterwards. A feature that doesn't build is left suppressed or out, and
  named. Of 136 parts that passed before, 21 pass now; the rest show what is not yet read directly.
  Assemblies and parts with no feature history still use their saved bodies.
- Weldment members are reported as not converted: their anchor, corner and up direction were
  assumed, not read.
- Stop a command-line rebuild after 270 seconds, so a slow part still gets its report and design.
- An extrude the file records as up to next is written as SolidCraft's up to next, not as a depth
  guessed from the part's flat faces.
- Read a draft whose neutral plane is a face of an earlier feature.
- An extrusion that ends at a sketch point, one way or both, takes its depths from where the file
  says those points lie (10 private parts have one; a washer among them now rebuilds from its features).
- Read an extended surface and write it where its picked edges and distance resolve.
- Separate pieces that an imported part keeps as shells of one region are written as solids of their
  own, not as hollows in the largest piece. Such a part had a wrong volume, or opened with none.
- Where a four-edge blend face misses its own edges, fit it through them, so SolidCraft keeps the
  face and the part opens as a solid.
- Read a revolved surface with its thicken, and an offset surface, where the recorded picks resolve.
- Read edge flanges that pick a repeated single face, and the faces a hem picks.
- A picked region that names curves its sketch has no record of, such as edges of the body, is read where
  there is one way to take them, or one that fits the boxes the record keeps. Otherwise the feature is
  suppressed, and the report gives the number of ways. Of 419 private parts, 3 more match their saved
  solid.
- Skip a search for a round's or chamfer's edges that one feature's edges alone rule out. Two
  private parts that took over 90 seconds take 7 and 19.
- Read weldment members and absorb weldment containers; write `frame_member` where the path and
  profile orientation are established.
- Read a picked region whose outline and holes are written as one run where they have several curves
  each, not only whole circles, and one whose last piece is left out with no other piece of that curve
  (Python too; it had neither). Five private parts have the first and one, a gear, the second: the gear
  now rebuilds from its features.
- A feature suppressed in the configuration read is left out of a part's tree, as it is in the saved solid.
- Read the transform that places a sketch wherever it is in the sketch's record, and the first of
  the two where it has two. Of 419 private parts, 23 more match their saved solid.
- A shell opens several faces where the part keeps little of them, not only one.
- Edges of long threads and coils follow every turn: a curve taken from a surface was sampled at
  too few points, and a point of an intersection sent to another turn is no longer kept. Three
  parts that opened as loose surfaces now open as solids.
- Read a sketch of thousands of points without stalling in the search for ellipses (one private
  part's sketch of 4,856 points took over 200 s, now about 7 s).
- Tell regions between the same two circles apart where one circle is a model edge or was drawn again,
  by the side the record gives (one private part now rebuilds from its features).
- The memory limit of the conversion tools counts the processes a tool starts too: under a virtual
  environment's `python.exe`, which only starts the real one, it never applied.
- Read weldment members and absorb weldment containers; write `frame_member` where the path and
  profile orientation are established.
- Take a region curve number with no record, between two parts of one line, as that line, and tell
  apart two regions of the same curves by their sides (34 parts have such sketches; none newly passes).
- A cylinder face between two edges, one doubling back round it (a thread run out into its
  shank), is written as parted bands where SolidCraft opens the part as loose surfaces otherwise.
- A sweep's profile takes a plane that crosses its path, where the first one read lies along it.
- A helix drawn after both of a cut sweep's sketches is read as going round the later circle.
- A sweep whose path sketch another feature took up no longer stops the whole conversion.
- A feature taken for an extrude where KeyWords lists another type is read as that type (seen
  on a private part's half revolve); a part revolve or revolved cut whose angle record isn't found
  takes KeyWords' angle rather than a full turn (seen on a private part's 40 degree cut).
- Read a loft from the edge of an extrusion's cap to a sketch, where its records name only faces
  beside that edge: the rebuild tries either cap. One local motor now rebuilds from its features.
- Read a sketch-driven pattern whose points form a grid with the seed at a corner, as a rectangular pattern (neither test part passes yet).
- A loft whose sketches each hold several circles takes one circle of each, where the writer
  passed them all and SolidCraft refused the loft.
- Write equal offset dimensions drawn on both sides of a centre line, also where a side is drawn
  in several pieces; they were dropped.
- Read sketch blocks: a profile made of its own curves with copies of a block placed and turned on
  it is now read as one profile (19 local parts that used to open as their stored solid).
- Refuse damaged or crafted files instead of crashing, looping or running out of memory (stream and chain lengths, curve and surface sizes, saved paths that climb out of the parts folder), and stop a fillet naming many sizes from building millions of combinations.
- A rebuilt part with several touching bodies is no longer rejected by the shape check, which
  paired a face of one body with the face of another in the same place.
- Read a loft between a sketch and the end face of an earlier extrusion: the face's outline is
  projected into a sketch and used as the profile. Such lofts were reported as unread.
- A circular pattern whose feature record was taken for a face's id record is read: two private
  gear parts had an unread pattern for it.
- A circular pattern of fillets or chamfers whose copies fall on each other rounds each edge once,
  as one feature: one private gear part now rebuilds with the right shape.
- Read sketch text in more layouts, with several texts in one sketch and each character at its own
  place, so lettering lands where the saved solid has it, and draw curved letters as the curve
  the saved solid has.
- Read a draft whose neutral plane is stored on its own (one public part; it does not pass yet).
- Keep a centred rectangle's sides straight where the file's curve records draw them so; they were
  read as arcs about the centre.
- A thread cut into a bore of its own diameter keeps the bore and takes the source's thread form
  and starting angle, where it was rebuilt as a narrower metric thread.
- Compare faces without their body's name, which made matching multi-body parts read as different.
- Take either side of a circle cut by a line through its centre, where the file names only the line and the circle.
- Read a sketch that came in empty from the same configuration's other record of it: two public
  parts now read their revolve, and one screw rebuilds with the right shape.
- A configuration table or design table makes no solid and is no longer reported as an unread
  feature (six public parts). It does not make any of them match by itself.
- When every edge of a fillet lies between the same two faces, pick them by position: a
  generated edge name changed with a sketch edit, and one public part now keeps its fillet.
- Read an extrusion in two equal directions as two-sided when its records don't say which side
  each depth is, and find the KeyWords entry of a feature with an apostrophe in its name (such a
  cut was read as through all).
- Fillet edges: pick the walls of thin extrudes, say which body the edges are on where two bodies
  share edge names, and leave out edges a later fillet or chamfer names again. Two public parts now
  build a fillet that was refused, matching the saved rounds; neither part matches in full yet.
- Revolve about the sketch line the file records, where it can be read, instead of a guessed
  default axis.
- Re-check recorded circle centres after construction circles are read: one public bracket now
  keeps all 25 sketch dimensions (its shape still differs).
- Try the direction the file records first for a cut or boss that starts at an offset: one
  public part rebuilds in about a third of the time.
- Assembly import: a SolidCraft fastener used in place of a Toolbox part is named, and given the
  part number, of the SolidWorks configuration (its designation), not SolidCraft's ISO name.
- Recover parallel mates stored as two plain face references: 12 more joints on three public
  assemblies, with no part moved.
- Recover distance mates stored as two plain face references whose faces are the saved distance
  apart: 18 more joints on three public assemblies, with no part moved.
- Map GB fastener standards, more ISO and DIN ones and Toolbox ANSI inch parts to SolidCraft's
  fasteners, and place a DIN or substitute part whose outside sizes differ instead of leaving it
  out.
- Read a From: Offset start on a through-all cut and keep the cut through all: one public part
  (RJ45) now rebuilds from its features with its shape checked.
- Recover coincident mates stored as two plain face references where the faces already meet: 36
  more joints on two public assemblies, with no part moved.
- Add a table from SolidWorks Toolbox fastener designations to SolidCraft 0.79.0's Insert
  Fastener sizes, with its gaps (`sw2sc/fasteners.py`, `docs/fasteners.md`).
- Assembly import writes SolidCraft's own fastener for a Toolbox part whose file is missing, or
  whose size's solid the file doesn't hold, where it fills the box SolidWorks saved.
- Read the feature tree of a Toolbox part from the configuration it was saved in: five public
  fasteners that had no feature list now list their features.
- Recover concentric mates whose two sides are stored as plain face references: eight more
  joints on one public assembly, with every part staying where SolidWorks placed it.
- Read end type 1 as through all on extruded bosses and cuts, instead of keeping a leftover
  blind distance from the records.
- Read the path of a curve-driven pattern from its one sketch reference when the path is a spline
  or a sketch already used elsewhere.
- Try a cut's sketch on its other recorded plane first when that takes the same volume and leaves
  clearly more of the part's edges: lettering on one public part no longer comes out mirrored.
- Run a curve-driven pattern along a construction line of its path sketch, the copies spread
  equally from end to end: the pattern copies on two public parts now move by exactly what the
  saved solid shows. Neither part converts fully yet (rounds still fail to build).
- Try each connected curve chain of a curve-driven pattern's path sketch, and keep the pattern
  pointing at its path sketch when the tree is kept over an imported body. Two parts gain a
  pattern in their tree; neither matches the original shape yet.
- Remap sketch references in through-point planes when placing features, and check projected
  corners under dimension edits in both directions.
- Try source-linked imported sketch anchors and cylindrical shells with a recorded rim radius
  equal to their thickness. Continue the search when an empty profile has no volume bound.

- Retain collinear angles as reference dimensions when the same lines have a recorded parallel relation.

- Read circular sweep diameters and write their editable profiles in Python, matching the Rust converter.

- Verify editable distances to placed points outside a blind extrusion profile by
  measuring the solved sketch after an edit.

- Read stored sketch text contours, font names and size fields for diagnosis in both
  readers. Editable text delivery remains gated on verified placement and geometry.
- Add an opt-in saved-solid placement gate and frozen native text links that retain the
  stored contour samples in both design writers.
- Promote uniquely placed text sketches in the converter and keep unresolved text blocked.
- Try small dimension edits before larger ones in the delivery audit, so topology-sensitive
  downstream features do not hide a dimension that still rebuilds at a smaller change.

## [0.19.3] - 2026-12-28

A small update: a new option when opening a part, and fixes.

### What to test

- **Keep the tree when the rebuild fails** (issue #20). In SolidCraft, tick it when opening a part; on
  the command line, use `python -m sw2sc convert --keep-tree`. Try it on parts that arrived as a plain
  solid: you should get the tree as far as it builds, with the import report naming what was left
  out and why. The shape will not match your part, and the report says so.
- With `python -m sw2sc convert`, parts with rounded grooves, ball ends or ring-shaped faces made by a
  revolve: more of them should open as closed solids.

<!-- end of release notes -->

### Added
- An option to keep the editable feature tree when the rebuild fails (issue #20). In SolidCraft,
  tick **Keep the tree when the rebuild fails** when opening a part; on the command line, use
  `python -m sw2sc convert --keep-tree`. You get the tree as far as it builds instead of the
  imported solid. Features that fail are suppressed, features that couldn't be read are not in the
  tree, and the import report names each with the reason. **The shape will not match your part**,
  and the report says so. Without the option, nothing changes.

### Fixed
- Long messages in the import report, such as "the fillet is larger than the faces beside its
  edges allow…", are no longer cut off part-way.
- Python converter: a circle spun into a sphere or a torus is written as that exact surface, as the
  Rust converter does.

## [0.19.2] - 2026-12-28

A large update since 0.19.1. Far more parts should open with an editable feature tree, and
assemblies and sheet metal are new areas. Please test it and tell us what fails.

### What to test

**Assemblies (new in the plugin)**
- File › Open a `.sldasm`, with its parts in the same folder or below. Parts should sit where
  SolidWorks placed them, with their part numbers and descriptions.
- Mates should arrive as joints (coincident, distance, parallel, concentric, angle, perpendicular,
  slot, cylinder to plane, lock). The import report lists any left out. Linear and circular
  component patterns arrive as patterns.
- For large assemblies, try `sw2sc-linked` or `python -m sw2sc linked`: one linked file per part and
  subassembly. It rebuilds each part's feature tree within a time limit; `--solids` takes solids only.

**Sheet metal (new)**
- Base, edge and contour flanges, tabs, sketched bends, break and closed corners, the part's
  thickness, bend radius and K-factor, and "convert to sheet metal".
- Where the tree can't be rebuilt, the part may still arrive recognised as sheet metal, with a flat
  pattern.
- Unfold and fold are experimental.

**Features that are new or much wider**
- Lofts (with guide curves), boundary boss and cut, sweeps, ribs, gussets, drafts, combine, split,
  scale, delete bodies, imported bodies with features built on them, multi-body parts.
- Splines and ellipses in sketches, sketch patterns, 3D sketches, picked sketch regions.
- Hole Wizard holes, slots and countersinks (English and German names).
- Extrudes: start offsets and "From" faces, up to next or up to surface, draft angles, thin and
  two-direction extrudes, cuts from an open line.
- Fillets and chamfers: many more edge selections, variable and full round fillets, two-distance
  chamfers, and much better reading of older files.
- Material, custom properties, author and dates.

**Faults fixed: please retest parts that failed before**
- Parts that arrived as a plain solid under SolidCraft 0.69 and later, only because of a new note
  SolidCraft adds to cuts.
- Parts that opened as loose surfaces, or with faces missing.
- Holes, slots and sketches placed mirrored, turned or in the wrong plane.
- Sketch dimensions missing, showing an old value, or doing nothing or conflicting when changed.
- Imports that stopped part way, gave nothing, or used very large amounts of memory.
- Rebuilds accepted although something sat in the wrong place. The shape check is now stricter
  (faces, edges and centre of mass), and large parts rebuild faster.

**When testing, please check** that the shape looks like the original (not only that the volume
matches), then change a few dimensions and see that the right things move.

### Where it stands
- In our last full run, on a build from shortly before this release, 119 of 200 test parts were fully
  right. That run used SolidCraft 0.75.0 plus some of our SolidCraft fixes that are not in a release
  yet. It is the set we develop against, so expect a lower rate on your own parts.
- Many parts still arrive as plain imported solids, with a report saying why. Parts with sketch
  lettering are a known case.
- Large parts can take several minutes.
- A few parts differ very slightly because the SolidWorks file itself only approximates a surface.
- The plugin asks for more memory than 0.19.1 did (up to 4 GiB).

Report problems as [an issue](https://github.com/bobthecooldad/sw2sc/issues) with the SolidCraft
version, the import report, how long it took, and whether you got a tree or a solid. If you sent us
parts before, please try them again with this release.

<!-- end of release notes -->

### All changes since 0.19.1

- `python -m sw2sc linked` does in the Python converter what `sw2sc-linked` does: an assembly as a
  folder of linked `.scprt` and `.scasm` files, with the same options, report and exit codes.
- `sw2sc-linked` rebuilds each part's feature tree by default, within a time limit per part
  (`--part-time`), and `--solids` takes solids only. Component patterns become SolidCraft
  component patterns in the linked assembly files.
- Fixed: a linked assembly whose joints moved a part no longer keeps those joints in its file.
- Fixed: a boss extruded through all is written up to the body's far face, so it still ends there when a
  wall dimension is changed, and rounds that name its edges keep them.
- Faster rebuild of parts with a shallow cut or boss buried inside them: where only the centre of mass
  shows its direction is reversed, it is turned round before the two solids are compared, and a design
  once turned down is not compared again.
- Rebuild: a chamfer's edges and directions are checked against the chamfer's own faces in the
  part's solid. Edges that fit them are offered, an edge a later chamfer's face shows was given to
  that one is dropped, and a branch where none of a chamfer's edges are left is given up.
- Fixed: an offset dimension that names no curve, on an offset path edited since it was made, is
  now kept: a half round of half its distance at one end tells which lines it holds.
- A closed spline that is smooth where it closes is written as SolidCraft's periodic spline through its
  points, so dimensions on those points drive it.
- Fixed: a sketch with a picture in it takes its dimensions' listed values too, so an older record
  under the same name no longer wins.
- Fixed: a sketch pattern of spokes meeting at its centre, or one whose curves the file numbers from
  another start, keeps its number of copies.
- Holes placed on points held to a dimensioned layout sketch (a bolt circle, also one on a parallel face) now follow its dimensions.
- The dimension check counts a depth that runs well past the material as driving its feature when a much smaller value moves that feature's body, though a later feature then loses an edge.
- Plugin: a sketch with circles or arcs tries first the plane that puts them about round faces of
  the part's own solid.
- Fixed: an extrusion ending a distance off a face keeps that distance as its dimension where loops
  of its sketch are left out, instead of a plain depth.
- Plugin: a point at the intersection of two lines (a virtual sharp) is tied to both.
- Fixed: in the plugin, the pass that ranks ways by the part's surfaces runs only in what is left of
  the search's time. In time of its own it ran some parts past the plugin's limit, and they came in
  as nothing rather than as their solid.
- Fixed: a rebuild with a flat face on a plane the part's solid has no face on is rejected without
  cutting the two from each other, which SolidCraft could take many minutes over.
- Fixed: a dimension of no length, written as several constraints, no longer makes its parameter
  follow itself, which lost every sketch dimension of the part.
- Plugin: a chamfer whose edges need its two sides the other way round from one another is written as
  two chamfer features (SolidCraft has one direction for a feature).
- Plugin: a thin extrude listing no depth is read as ending at a face of the body, not left unread.
- Plugin: the radial offset between concentric rims is written, and coradial arcs are held equal.
- Plugin: a point-to-line distance is measured from the origin where the point read would shape nothing.
- Plugin: curves that a sketch's relations number by place have their points numbered by place too.
- Plugin: where nothing else rebuilds a part, each step goes on from the few ways whose faces lie
  most on the surfaces of the part's own solid, so a wrong early direction, arc or pattern way the
  volume and box let through no longer ends the rebuild.
- Plugin: a linear pattern also tries the way along its seed sketch's normal, after the others.
- Plugin: a flat 3D sketch read as a profile keeps its dimensions, measured from a held centre line.
- Plugin: an extrude's "From: Offset" is read and starts it that far from its sketch's plane.
- Plugin: a cut that KeyWords lists as `Cut` takes its blind depth from there, not through all.
- Plugin: a construction rectangle holding the points a distance is measured between is drawn, so
  those dimensions move the profile.
- Plugin: a linear pattern whose renamed count and spacing the records don't hold takes the whole
  number as its count and the decimal as its spacing.
- Plugin: a circle no whole-circle record draws takes the centre and radius of the one record that
  starts at its point, and a sketch on a plane offset along itself is put on the offset plane first.
- Plugin: a round between a mirror's face and a side is tried on the seams where that feature's faces
  meet their mirror images.
- Plugin: a 3D sketch whose lines close into loops on a plane across a model axis is read as a
  sketch on that plane, and the feature after it can take it as its profile.
- Plugin: a cut's second direction is read from its depth points, as a boss's is.
- Plugin: an arc with no line along it at either end is first tried the way round its own record
  draws it, so a boss round a shaft reaches it and the rib and rounds after it build.
- Plugin: a sketch whose plane reference could be the last sketch's also tries the one written after
  it, and a loft that never builds tries the other planes its sections could be on.
- Plugin: a reused sketch closes its region with the model edge it took the first time.
- Plugin: a zero offset of an edge arc is kept as a reference dimension.
- Plugin: an extrusion's "From" condition (a face, plane or vertex instead of the sketch's plane) is
  read from the file, and the extrusion is tried from the body's faces parallel to its sketch,
  including spans from one face to another where it has no depth of its own.
- Plugin: a cut that removes nothing as drawn tries its sketch's other planes before keeping the other side.
- Plugin: a round on the mouth of a through cut, named by the cut's end, is found.
- Plugin: a two-direction extrusion with unequal depths tries the recorded way round first.
- Plugin: a 3D sketch that is not read whole no longer stops the feature tree being rebuilt; the
  shape check still refuses a build where a feature needed it.
- A sketch used by two features keeps its dimensions shared when the copy leaves out a line.
- A sketch pattern running two ways keeps both counts and spacings.
- The dimension check tries larger changes before calling a dimension without effect, for values that already reach past the material.
- An offset outline with mitred corners keeps its offset dimension when one side of it is construction.
- Plugin: where no other placing rebuilds a part, its sketches are placed by the transforms they keep, so one turned in its plane, or whose origin is off the model's on its face, lands where it was drawn.
- Plugin: a sketch keeps its projections where editing a dimension loses them one way only.
- Sketch relations naming lines past a hidden line are no longer dropped or put on the wrong line.
- Plugin: a line along an ellipse's axis that closes half an ellipse stays part of the profile.
- Plugin: an extrusion that reuses an earlier sketch reads its exact depth, not the rounded one shown.
- Plugin: a boss up to a surface found this way is no longer also treated as through all, and the levels
  where the part has edges along its outline are tried first.
- A zero offset dimension (stored when edges are taken onto a sketch) is now kept as a driving dimension.
- Plugin: a chamfer given as a distance and 45 degrees is also tried that way, which differs from two
  equal distances on a curved face.
- Plugin: the shape check allows a face thousandths of a millimetre wide that the part's own solid
  leaves out.
- Plugin: a sketch with several offsets to both sides of a line writes each one's dimensions.
- Tools: the dimension check no longer stops on a relation it cannot solve.
- Plugin: a rebuild near the part in volume and area has its sketches turned or mirrored one at a
  time, keeping what puts the most of the part's surfaces where the part has them, so holes read
  mirrored or half turned no longer lose the tree. A cut to the next face that the part shows running
  through a later boss is made after that boss.
- Plugin: a sketch point is no longer projected from a corner where a dimension edit would then fail
  the sketch.
- Plugin: a curve pattern whose path is a chain of sketch lines and arcs is rebuilt as a pattern along that path.
- Plugin: a boundary boss or cut is read as a loft between its profiles, and a loft whose second profile is
  stored as a back reference keeps both profiles.
- Plugin: a fillet whose record is stored under another class name, but which the part lists as a fillet, is read.
- Plugin: a fillet or chamfer can find an edge on a rib's flat face, which SolidWorks numbers as a side and SolidCraft names the rib's start or end.
- Plugin: an offset dimension with no named edges now drives both sides of an offset outline, told by the corner arcs that differ in radius by its value.
- Plugin: the search gets further with cuts whose flip side to cut is taken: that way is tried early
  when the solid sticks out of the part's box, a recorded through-all cut may take nothing, and it
  is no longer tried up to faces.
- Plugin: a cut whose sketch repeats the part's outline round what it cuts (a lettered pocket inside a rim)
  is now tried without that outer loop.
- Plugin: a cut up to the next face that starts off its sketch's plane is now tried that way, and a circle
  inscribed in its sketch's square can be the profile alone.
- Plugin: a cut whose outline is closed by the part's own edges is also tried on the sketch's other
  possible planes, instead of being given up when it does not close on the first.
- Plugin: a cut's points on the part's corners only choose its plane where some of its lines also lie along the part's edges (a part had stopped rebuilding).
- Plugin: a part whose first shape is wider than the part itself, trimmed by a later cut, rebuilds: the search no longer holds it to the part's box, ends a boss up to a surface on the farthest face first, puts a row of cuts that fits the body before one that runs off it, and mirrors a pattern's original with it first.
- Plugin: a rebuild with the part's volume, area and box but its mass elsewhere is retried with a
  sketch turned half round in its plane, so a plane read the wrong way round no longer loses the tree.
- A cut or boss saved ahead of the sketch drawn inside it now finds that sketch. Both converters.
- Plugin: a sketch on an offset plane goes on that plane where it was read along itself, a cut up to the next face from it is tried both ways, and a mirror about such a plane finds it.
- A round with one edge SolidCraft says it takes the whole of is tried without that edge. Both converters.
- A part with a long feature tree no longer runs the plugin out of stack.
- A second thin extrude of a part is no longer left unread, and a plain extrude drawn on a thin
  one is no longer taken for a thin one with no wall. Both converters.
- Plugin: a cut through both halves of a circle a line runs across now cuts the whole circle, a
  split's plane is also tried as its record gives it in the plane's own axes, a split may take any
  of a part's bodies, and the shape check now pairs a round face SolidCraft cuts at its seam and
  tells apart faces two bodies name alike.
- The shape check no longer draws sketches in its comparison pictures, so a sketch the part shows is not counted as a shape difference.
- Plugin: a scale keeps the factors it was given where its record lists the bodies it scales, scales every body, and an uneven scale no longer writes a file SolidCraft refuses to read.
- Plugin: a fillet on the floor of a shelled part (a tub) is now rebuilt.
- Combines of all the part's bodies are now rebuilt, the way they combine checked against the shape.
- Plugin: an angle dimension on a line named only by its saved record now drives the sketch.
- Dimension check: a note typed straight after a dimension's value (such as a fraction) is no
  longer read as part of the value.
- Two holes in one sketch could be read round the same centre, leaving one hole out of the part.
- Gussets are now converted: the profile the gusset draws, extruded by its thickness both ways,
  as a body of its own.
- A draft of a round face is now read: its face record runs longer than the reader looked, and a
  following feature's sketch stored next to it no longer gets in the way. Both converters.
- Plugin: the points that hold a sketch of converted edges to the model's corners are now projected
  from those corners, so the sketch follows when an earlier dimension changes.
- Plugin: an offset drawn to both sides of construction lines now keeps both distances, and a
  hole placed on a dimensioned point of a layout sketch follows that dimension.
- Plugin: a diameter dimension that lands on a curve without a centre no longer stops the whole
  import.
- A sketch used by two features keeps each copy's outline offset on that copy's own dimension, which follows the first copy's. The dimension check accepts a follower that reaches no profile when the first copy's responds.
- Tools: the picture comparison no longer counts how dark an outline both models share is
  drawn, as where a round face's seam edge falls on the other side of it.
- Plugin: the sketches a sweep, loft or rib is made from are now hidden, as SolidWorks shows
  them, instead of being drawn over the part.
- Python converter: a sketch whose origin is moved from the model's (a circle drawn on the model's
  origin) is now placed as the plugin places it.
- Plugin: a polygon's size dimension on its inscribed construction circle now changes the polygon.
- Lofts and cut lofts are now converted, with their guide curves. Where the guides run straight
  from profile to profile, the walls are built ruled between each two profiles.
- Plugin: a width that equal, tangent arcs already fix is now written as a reference dimension, so
  changing the other one no longer makes SolidCraft report a conflict.
- Plugin: sketches hidden in the active display state are now hidden, not only those hidden in
  every display state.
- Plugin: when two features use one sketch, the copy's dimensions now follow the original's, so
  changing a dimension moves both features.
- Dimension check: a dimension of a sketch of circles that no feature uses is now tested by
  extruding that sketch in a copy of the design, instead of counting as having no effect.
- A cut limited to some of the part's bodies (its feature scope) now cuts only those. Both
  converters.
- Plugin: in a part of several bodies, a cut whose material an earlier cut has already taken no
  longer stops the rebuild.
- Plugin: offset dimensions that name no curve are now placed by the file's own record of each
  offset.
- Plugin: a blind cut that runs both ways from its sketch now cuts both ways.
- Plugin: a sketch dimension the others already fix (a slot width its end circle already sets) is
  now written as a reference dimension, so changing the driving one no longer conflicts with it.
- Plugin: a slot line that only touches its end circle at the top, bottom or side is now tied there,
  and saved relations marked with the second relation form are read.
- Plugin: an offset drawn to both sides of its lines now keeps both distances as dimensions.
- Plugin: picked slot regions that run round a full circle are now read, so their cuts keep their
  outlines.
- Plugin: a dimension across the gap to a patterned copy now drives the pattern's spacing
  instead of conflicting with it.
- Plugin: two rounds that run into each other across the face between their edges are now
  rebuilt as a fillet of their own, meeting in a crease as SolidWorks builds them. One radius of the
  pair is written one part in a million larger, which is what makes SolidCraft keep both.
- Plugin: every further offset dimension of a sketch is now read with its current value.
- Plugin: a cut drawn on a face is no longer placed on the mirrored side when most of its points
  sit on the part's own corners the other way round.
- Plugin: the shape check no longer rejects a rebuild whose faces all match but whose edges are
  cut into pieces at other places.
- Plugin: cuts whose sketch region record names only part of what bounds them keep their curves,
  and stray lines lying along a longer line are set aside.
- Plugin: a split cut by a sketch of two separate lines is now rebuilt, and older files'
  split sketch references and hidden-sketch settings are read.
- Plugin: a revolve drawn on both sides of its axis now turns one half of the profile.
- Plugin: a fillet with several radii on many edges now takes each edge's radius from the round
  the part has beside it.
- Plugin: the offset dimension of older files is now read, and an offset between two circles keeps
  its distance as an editable dimension.
- Plugin: a base revolve and fillets kept in the configuration's own stream are now read, and a
  pattern can repeat a revolved cut.
- Plugin: a blind cut whose depth was renamed now keeps its depth.
- Plugin: features a Toolbox part switches off in the configuration shown (a screw's thread) are
  left out of the rebuild.
- Plugin: a hexagon socket or other regular polygon can now be tried a quarter turn round.
- Plugin: a picked region whose record leaves out its last piece is now read, and a copy of that
  sketch keeps reading its own regions.
- Plugin: a sweep with a circular profile is rebuilt, its diameter a parameter. Where the part's
  file keeps the swept bends as spline approximations, up to 0.005% of volume is accepted (see the
  README).
- Plugin: old files that keep several sketches in the configuration's own stream now have each
  one read, and a linear pattern whose two dimensions were renamed gets its count and spacing.
- An imported body that features are built on is now found in the import's own records, so the
  features after it can be rebuilt. Both converters.
- Plugin: straight sketch patterns keep their numbers of copies and spacings as parameters, and two
  patterns with the same number of copies are written instead of skipped.
- Old files: fillets and chamfers whose face numbers lie close together where the file's own count
  drifts are now read. Both converters.
- A rib with a draft angle is now read, and written with its draft as a parameter. Both converters. An in-plane rib keeps SolidWorks' thickness at its sketch line, and the rebuild tries the draft leaning each way.
- Plugin: a sweep whose path sketch writes its plane after its curves is rebuilt.
- Plugin: in an inch file, a one-figure dimension such as a 1 inch diameter now tells the unit.
- Plugin: an offset between two circles that names neither is kept.
- Plugin: a last boss that only touches the part is tried unmerged, as a body of its own.
- Plugin: a cut through a thin wall is no longer taken for a thin cut itself.
- Plugin: diameters measured across a horizontal centreline that reads no curve are kept.
- Plugin: a dimension from a line to the edge of an arc or circle is kept.
- Plugin: a sweep that only touches the part is tried as a body of its own.
- Plugin: a contour picked by its outline is filled, loops inside it included.
- Plugin: a sketch whose own origin is away from the model's is also tried placed by the model's.
- Plugin: an extrusion ending up to a face is also tried from the plane of the extrusion before it.
- Plugin: a cut or boss ending a distance off a face is rebuilt with that face and offset.
- Plugin: a fillet with several radii gives each edge its own.
- Old files: more fillets and chamfers that name faces by number are read, including faces first written
  by the feature that made them.
- Old files: a fillet or chamfer where one face number names nothing is now read. The edges with that
  face as a side are left out, when three in four remain; the rebuild still has to match the part.
- A cut or boss recorded before its sketch now takes the sketch KeyWords names for it, not the one
  before it. Both converters.
- An open profile's last side recorded as construction is tried as a drawn line in the rebuild.

#### Added
- The plugin's import dialog has a tick box, "Keep the feature tree when a round differs slightly" (off by default).
  SolidCraft trims a round that runs off a narrow face with the side face, where SolidWorks keeps the edge. Ticked,
  such a tree is kept when it is within 0.01% of the volume, and the report says by how much it differs.
- A fillet whose picked edges mix inside and outside corners, which SolidCraft refuses, is tried on fewer edges.
- Sketch relations whose point handles carry a tag the file gives no handle class are now read, so those
  sketches keep their coincident, midpoint, symmetric and similar relations. Both converters.
- A picked region whose record lists an edge of the model with no curve number, between two pieces of one
  curve, is now read. Both converters.
- A chamfer that is refused with its edges' tangent chain is tried without it, on every piece of each circle's
  rim: SolidWorks names a rim once where SolidCraft may have it in two. Both converters.
- A circle a sketch stores twice, neither record having made a face, is first left out of the extrude that
  uses the whole sketch, then kept if that does not fit. It cut one hole too many. Both converters.
- A sketch dimension is now read from the record whose value SolidWorks shows for it, and as an angle where that
  has a degree sign. An earlier state, or another dimension that once had its name, was read before in some
  sketches, and some were not read at all. Both converters.
- Construction circles and arcs that only a curve record holds are now drawn, so the sizes and relations that name
  them are written. Both converters.
- A radius or diameter finds its circle or arc by its place among the records, and an angle can be measured to a
  model edge. Both converters.
- A sketch relation that is no longer in force is no longer written, nor joined to the one before it. Both converters.
- A sketch's relations now say by which numbering they name its points, where its dimensions don't. Both converters.
- A sketch relation can also name its lines and arcs by their place among the curve records, as it does its points.
  Where that is a sketch's way, many of its relations were not written, mirror relations above all, and changing a
  size could then fail. Both converters.
- The place where two curves meet (a virtual sharp) is no longer pinned, so a size measured from it can change.
  Both converters.
- A part of several bodies whose own solid comes in as one body can now arrive as a tree. The plugin compared such
  a rebuild by volume cuts only, which need one body on each side, and searched on until its time was up. The line
  where a rounded face closes on itself no longer counts as an edge the part lacks.
- A sketch drawn on a face now moves with that face when an earlier size changes. Every sketch was written on a
  fixed plane, so a thicker plate left a cut below its top. Only a sketch the file records as drawn on a face is put
  on one, only where exactly one flat face lies in its plane, and only where the solid stays the same. Others keep
  their fixed plane. Both converters. The plugin leaves this out where a part has used half its time.
- Read whether a boss merges with the bodies it touches. One that doesn't is written as a body of its own.
  Before, every boss after the first was joined. Both converters.
- Rounds and chamfers on faces a mirror or pattern copied are matched with those copies. SolidWorks gives all
  the copies one number, or a few, so the sets of copied edges that fit are tried. Both converters.
- A part with a sweep can come out as a tree. The sweep's path was left behind when the features were numbered
  anew for the delivered design, so no such part passed its last check. Both converters.
- The search for a round's edges matches each outline with one of as many sides first. A plate with every rim
  of its outline, slots and holes rounded ran out of time before. Both converters.
- Where a round's edges can't all be named, they are searched for again without what earlier rounds took the
  faces for, and with the edges the sketch draws smooth. An edge SolidWorks has in two pieces can be one whole
  edge, and a pad of several outlines keeps its faces' names where they lie flush with another's. Both converters.
- The search for a round's or chamfer's edges starts from edges the finished part no longer has, and knows a whole
  circle wherever it starts: a plate with many like holes used up the search on the wrong end. Both converters.
- A side face a round or chamfer names is now read, not searched for: its number is that of the record of the
  sketch curve it was made from. The search is kept for faces with no such record. Both converters.
- A picked region of a sketch can end at an edge of the body the sketch lies on: the edge is found on the rebuilt
  body and drawn in the sketch. Before, all the regions picked with it were lost. Both converters.
- A picked region can name a curve that was deleted and drawn again since, which has another number now. It is
  looked for among the sketch's curves that no region names. Also read now: regions inside an arc, regions bounded
  by one half of a circle drawn as two arcs, an outline written in pieces, and the regions of a sketch used twice.
  Both converters.
- A region that names an old curve lying over one it already has is read, and a curve found for a region has to
  meet its neighbours in every region it bounds. Both converters.
- Sketch splines take the curve their record stores, of any degree, closed or open. Before, only cubic splines whose
  points follow each other were read, as a curve drawn anew through the points. Splines can bound picked regions and
  can be construction. Both converters.
- A sketch used by a second extrude goes to that extrude, with the regions picked for it. The copy SolidWorks keeps
  for it was often given to the extrude before or after, which then used the wrong sketch. Both converters.
- Fillets, chamfers and variable fillets that name the end of one region of an extrude find its edges. Some of
  these ends were taken for sides. Both converters.
- Extrudes with a draft angle are written with it, one angle for each direction, driven by its own dimension. They
  were written with straight walls. Both converters.
- A picked region that SolidCraft doesn't find with the side of each curve given is asked for by its curves alone.
  Both converters.
- A boss or cut that takes its whole sketch, but whose record names one outline of it, is no longer cut down to
  that outline. Both converters.
- A circle that only an arc's record explains is now read as that arc. Both converters.
- A line whose own record says it is construction is now always read so. Some were taken for part of the outline.
  Both converters.
- Of two readings of a round's edges, one that names the same edge twice is tried last; an edge named several
  times counts once, and a straight edge a neighbouring round shortened counts as still there. Both converters.
- A chamfer given by two distances is now read as such; it was read as its first distance at 45 degrees.
  Both converters.
- An arc whose centre could be either of two points takes the one its own record has. Both converters.
- A Hole Wizard slot may lie outside the body and cut nothing, where no other way gives the part. Both converters.
- A round face that SolidCraft and the file cut open along different lines no longer counts as a different
  shape. Both converters.
- Keep the editable tree where SolidCraft can't build a fillet or chamfer. A fillet that is exactly as wide as
  a round face beside its edge is made 0.0001 mm smaller, and its dimension keeps its value. Up to three others
  stay in the tree suppressed, only where every difference from the part's own solid lies at their edges and is
  no larger than they can make. The report names them and says the shape is not the original. Both converters.
- A rebuild is told to be the part by its faces and edges first: each must be one of the part's own, within
  0.01 mm. SolidCraft can take minutes to cut two solids from each other that lie within thousandths of a
  millimetre, and may give no answer then. Where faces or edges don't pair up, cutting decides as before. A
  design found not to be the part is not compared again. Both converters.
- The plugin keeps to its 300 s. Past the limit the search still wrote out a design for each way it had left,
  for up to 80 s, and a last build could start just before the limit.
- Read the edges of fillets and chamfers in old files, which write a face in full once and name it by a number
  after that, the radius of a fillet whose dimension has a name of its own or is another one's, and the distance
  of a chamfer that has no name in the record. Both converters.
- Read the spacing and direction of linear patterns in older files, which store both without the
  empty text and with a shorter lead than newer ones. Both converters.
- A search is given up where the features left cannot make up what the build has too little of. This check
  was written before but never ran unless the part had a scale feature. At first it also turns back where
  the features left are only unlikely to make up the difference. Both converters.
- The search for a fillet's or chamfer's edges now stops when the time for the rebuild is up. It could run on for minutes past the 300 s, because it asks SolidCraft nothing and never looked at the clock.
- Checks that a delivered model follows every source dimension and matches the
  saved solid by surface distance and by picture, and generated right and wrong
  models that test the delivery audit itself.

- Read ribs from their own records and write them as SolidCraft ribs on their own sketch, with
  the thickness as a parameter. Drafted ribs and ribs on several contours are still left out.
- Read whether a combine adds or subtracts, and which bodies it takes. Combines are still left
  out, as their bodies are not yet matched to those of the design. Common volumes and combines
  in older files are not read.
- Read a rib drawn as several separate lines and write it as one wall for each line. Both converters.
- Read full round fillets, which have no size, from their three lists of faces, and write each with
  half the distance between its edges as the radius. The radius is a number, so it does not follow
  a later change of width. Both converters.
- Hide the sketches SolidWorks hides, read from the part's display states. A sketch hidden in only
  some of them stays shown, and so does every sketch where no state is recorded. Both converters.

- Extrude the regions of a sketch that were picked, read from the extrude's own record, where the whole
  sketch or guessed loops were tried before. Curves that only the record gives are added to the sketch,
  and an arc runs the way its record says. A choice that does not read whole is left as before. An
  outline picked whole is read whether one of its curves names it or all of them do. Both converters.

- Read whether an extrude adds or removes material from its own record. Its class number, type or name,
  used before, could say the wrong one. Both converters.

- Complete an outline from the sketch's own curve records where a line has only one end named by the
  points. The missing curve was looked for among the free points before, and often left out without a
  note. The curves already read keep their numbers and dimensions. Both converters.

#### Changed
- The plugin rebuilds large parts in less time, so more of them arrive with their feature tree inside
  its 300 s. It no longer has SolidCraft build a design again only to ask something else about it, and
  it matches the edges of fillets about three times as fast. The checks and the limit are the same.
- Compare the rebuilt part with its solid once, in the form that is delivered. The search compared its
  own form first and the delivered one after it. Anything changed after the comparison is still
  compared again. Both converters.
- Stop sooner where nothing more can be found. The edges of a fillet are not searched again for faces
  it does not ask about, the search goes on once from each solid that different ways to make a cut
  come to, and a build is given up when the holes still to come cannot take away what is too much.
  Both converters.
- The Python reader lists the same sketches as the plugin. It took a sketch that is listed without
  dimensions by its name alone, such as a flat pattern's bend lines, and missed a hole's placement
  sketch listed that way.
- Read sketch points whose record has another mark before the coordinates. They were taken for curves,
  and every curve that names its ends by a later place in the list got the wrong points. Both converters.
- Do not take a curve record for a point where the curve starts at the 31st point of its sketch. It
  moved the point with its number to the origin, and the curve was lost. Both converters.
- `check_shape.py` draws matched bodies under one name. SolidCraft hatches a cut face by the body's
  name, so three parts of the right shape failed on their cut pictures.
- Rebuild a cut that ends at the next face, or up to a surface, where that face is round or slanted or
  is not found. Only faces it could name were tried since the end condition is read, so such a part
  fell back to a plain solid. Both converters.
- Tell an extrude's end faces from its sides in fillet and chamfer selections by the class that names
  its face 0, whatever else that class's references carry. Both converters.
- Read more sketch dimensions and relations by the place of their points in the sketch's list of
  point records, where two or more of the sketch's own dimensions measure right that way. A
  distance stored under the wrong direction is written along the direction its value fits.
- Read the sketch curves that lie on a model edge, and measure a distance from the line it names by
  its place in the sketch's list of curves, a model edge too, in older files as well. A distance is no longer given to a
  line that another dimension or relation names. Both converters.
- Read the current state of each sketch dimension. Newer files keep its earlier states under the
  same name, and an earlier one was often read, or none. Both converters.
- Attach a distance to the points and lines its current record names, before searching for others
  that lie as far apart. Both converters.
- Read the gap between two circles with one centre as a dimension, one of them on a model edge too, and
  a distance to a circle's centre by the circle's place among the sketch's circles. Both converters.
- Write a circular sketch pattern as a SolidCraft pattern with its number of copies as a parameter,
  and extrude such a sketch as the area drawn, so that added copies count. Partial circles, linear
  patterns and copies that share a corner are still separate curves. Both converters.
- Read drafts whose list of face points comes after 12 zero bytes, not 16, as in files saved by
  SolidWorks 2012 and one later file. Both converters.
- Read all curves, dimensions and relations of sketches in files saved by SolidWorks 2012. A reference
  is 8 bytes there, not 12, so only the first curve of each point was read, no current dimension and
  half of each relation. Both converters.
- Read round sizes (such as 500 mm) in files saved by SolidWorks 2012. They were read four bytes off,
  as nearly 0. Both converters.
- Do not read a sketch pattern's number of copies as a distance of nearly 0, or give it a size its
  name stood for earlier. Both converters.
- Take the axis of a distance from its record's class where its points are as far apart both ways.
  It was always taken as horizontal, and changing it could conflict. Both converters.
- Find a sketch's ellipses faster in the Python reader, with the same result. One public part took
  610 s to read and now takes 26 s.
- `check_dimensions` changes a number of copies by one, and expects each one the file lists.
- `check_dimensions` compares the reading with the list of dimensions the file itself holds, and
  fails where one was not read or was read with another value. It used to leave those out.
- Read a distance of twice what it measures to a sketch's construction line, named by its place in
  the list of curves, as a diameter about that axis. Both converters.
- End an extrude at the sketch point its feature names, so that it follows the dimension placing
  that point. Its length was a fixed number. Both converters.
- Put the point that stands for the model origin at the origin where its record keeps another
  place, when the distances that name it all measure from the origin.
- Hold sketch points that stand for something outside the sketch, and tie the one at the model
  origin to the origin. Such sketches floated, and a changed dimension moved the whole profile.
- Write an angle that is stored under a distance's class.
- Leave out a sketch relation whose curve was not read, instead of giving it to the next curve.
- Stop the rebuild at once, with the reason, when the saved solid opens without a volume. No rebuild
  can match it. Both converters.
- Let a partial build reach past the part's box in the second pass of the Python search where a later
  round or chamfer can trim it, as the Rust search does.
- Fit the saved solid's edges ten times closer to the line where their two surfaces cross. Some lay just
  past the distance SolidCraft allows, it then refused to cut with the solid, and the plugin could not
  check the rebuilt part against it and kept the plain solid. Both converters.
- Find the edges of a fillet or chamfer that lie between two faces of an imported body. Both converters.
- Go past all sketch plane choices a stopped rebuild rules out in one step, in both searches. They
  were passed over one by one, which could use up the whole time limit.
- Give up at once on an extrusion whose profile does not close however it is drawn, in both
  searches, instead of trying it again on every earlier choice.
- Do not hold a rebuild to the part's size before a later feature moves a body, in both searches.
- Read where each extrusion of a shared sketch starts and ends, past the sketch's own copy inside
  its record, and try that height first. Both converters.
- Keep a feature whose name has a slash (a fractional-inch hole) when it is the first of its
  class. It was dropped from the tree without a trace, in both readers.
- Read what mirrors and patterns copy using every feature tag as an anchor, and read a pattern's
  exact spacings, directions and axis from its own dimensions. The rebuild tries that first.
- Let later mirrors and patterns add material when judging a partly built solid.
- Cut Hole Wizard slots as slots in both readers. The hole's own record says it is a slot and how
  long, whatever its name; the Python reader wrote them as round holes. Slots are placed from the
  record, but their length and width are not yet dimensions of the sketch.
- Place a hole by its profile sketch where its placement sketch gives no plane: the profile starts
  at the first hole and runs along it. This covers 3D placement points off any recorded plane and
  holes whose placement sketch isn't read.
- Read a rib whose record holds a copy of a sketch another feature uses: its thickness follows the
  copy, and only the curves the copy selects are used.
- Place Hole Wizard holes on their sketch's own plane reference, the last one in its
  records, instead of the plane of an outside point or line it is dimensioned to.
- Drill Hole Wizard holes first at the points the sketch's records mark as placed by
  the user, including one at the sketch origin, before trying other point sets.
- Read a hole's placement sketch in the plugin when KeyWords lists it as a plain sketch
  with no dimensions, as the Python reader already did.
- Keep the drill point angle of blind counterbored and countersunk holes.
- Read 3D sketch points, lines, planes, relations and dimensions from their entity
  records. Holes placed by a 3D sketch keep their placement dimensions, and free
  3D points and lines are written as an editable 3D sketch.
- Keep Hole Wizard features whose names contain `/`. They were dropped, which also
  shifted the source features of patterns.
- Read a neutral-plane draft's plane, direction and faces directly from its record,
  including several faces and curved faces, and write it with an editable angle.
- Tell copies apart by where they lie. A small hole copied to the wrong place on a large part
  counted as the same solid, so the right place was never tried. Which way round a circular
  pattern goes is now taken from the edges of the part's own solid.
- Repeat the original with its copies when a pattern repeats another pattern, as it already did
  for a repeated mirror.
- Built the saved solid's full-ring fillets whole in both writers. A ring's coverage was
  judged from nine samples of each edge, so a fillet round a closed edge could lose a slice
  and the part then opened as loose surfaces. Closed curves and rings are now fitted through
  their seam, and points are projected round a periodic surface's seam. An edge along which
  two surfaces only graze each other no longer gets a hook at its end.
- Aligned the Python writer's edges and fillets with the Rust ones: edges are moved onto both
  their surfaces, and a fillet gets a cross-section per radius of its length.
- Try first the fillet and chamfer edges that the finished part no longer has, in
  both converters.
- Read a fillet's selected edges past the list of its own faces, whose borders were
  taken for edges, in both converters. A list with fewer edges than that reading is not
  used, and chamfers are read as before.
- Give the Python reader's own callers the end points and direction of an extrusion,
  which only the converter got.
- Read the two end points of an extrusion's depth in files saved by 2016 or earlier, where
  the depth itself lies earlier too. None had been read. Both writers.
- Give up a partial rebuild that already holds less material than the part when only
  cuts are left, so a wrong earlier choice is corrected sooner, in both converters.
- Tell end faces from sketch sides and earlier rounds in fillet and chamfer
  selections by the class tags of the whole file. Match edges split into numbered
  pieces and rounds cut into pieces by later features, in both converters.
- Read a hole's sketch plane in its own axes when the plane reference records it as a
  rotation and a translation, trying that before the other readings.
- Read a record as a Hole Wizard hole when KeyWords lists it as one and only its class
  number says cosmetic thread.
- Stop the plugin crashing on a hole whose 3D placement sketch has no points read.
- Read the two end points an extrusion's depth measures between. They give its sketch's plane,
  including planes that were misread, its side, and a second depth the other way. Both writers.
- Read each extrusion's saved direction and missing end condition from its end record and
  try that side of the sketch first. Starts inferred from the body come after the sketch's
  own plane. Applies to both writers.
- Order sketch planes by the drawn outline only, leaving out arc centres and relation points,
  and a cut's planes by the part's edges along its outline. Turn arcs whose way round the file
  leaves open, and choose the face of an up-to-next cut, by the part's own edges.
- Retain record-backed helical sweep candidates in both writers and rank crossing
  circular profiles using corroborating reference rims. Complete shape checks
  remain required for delivery.
- Align arc-centre ranking across readers using recorded radius lines and
  adjacent-arc tangencies. Reconcile reciprocal centres using unique segment
  records and retain independently readable sketches alongside imported solids
  when verified.
- Preserve source-local assembly placements when host joint motion cannot be
  verified. Add a delivery audit for assembly structure and placements.
- Try bounded straight-line region unions with source dimension targets intact,
  and recover corroborated orthogonal circle-centre dimensions in both writers.
- Recover projected lines for point-line dimensions when stored attachments and
  raw point records identify a unique match.
- Reject sketches containing splines when selecting a straight pattern path or
  a single or chained split tool, consistently across Python and Rust.
- Correct elapsed-time accounting in the plugin search and verify delivered
  feature trees, geometry and linked dimension identities in regression reports.
- Reconcile corroborated arc centres and sketch frames, retain alternative
  sweeps, and recover independently supported point-to-axis dimensions.
- Align Python and Rust recovery of uniquely exchanged or equal-radius circle centres.
- Prefer explicitly identified whole-body mirror targets and source-sketch
  directions for patterns. Unclassified combines remain unresolved.
- Mirror the tighter Boolean shape and volume checks in Python. Direct shape
  checks also reject inconsistent volumes. Face inspection remains approximate.
- Preserve a complete, explicitly referenced open chain of straight sketch lines
  as a split tool in both converters when the chain is unambiguous.
- Recover additional point dimensions from independently corroborated raw record
  positions, retaining earlier resolutions and leaving ambiguous arc endpoints open.
- Prefer complete face-plane frames corroborated by the stored normal and inverse translation.
- Recover corroborated named-plane origins and spatial line point IDs in both readers.
- Rank distinct rebuilt fillet edges ahead of collapsed selections, then use
  source endpoint faces to rank the remaining candidates.
- Search individual nonconstruction split curves and leave untyped extrusions
  unresolved when their operation lacks independent evidence.
- Retain the identity of a corroborated untyped extrusion as a TBD so
  later face references remain available in both readers.
- Consider bounded coplanar cap aliases for straight edges on joined pads.
- Corrected drifted feature classes when independent class introductions
  establish unique ownership in both readers. Unresolved operations remain TBD.
- Recovered construction lines corroborated by saved segment numbering, direction and
  point incidence in both readers. Both writers retain a sole full-circle sweep path.
- Recovered validated legacy sketch dimensions from saved curve references and retained
  additional face-frame orientations in both readers.
- Scoped variable-fillet dimensions to their own feature. Added bounded joined-pad
  face candidates and checked split-tool references using the rebuilt prefix.
- Removed the fillet search shortcut that constructed edge selections from the
  reference solid. The rebuilt geometry remains subject to verification.
- Reused existing edges for attached sketch lines and checked independent line
  pairs against their associated saved distances in both readers.
- Aligned Python with Rust for undimensioned through-cut records that retain a
  default length.
- Treated a sheet cut's thickness reference as part of the sheet rule in Python,
  matching the Rust reader.
- Aligned Python sketch, blend, sheet-feature and placement handling with Rust in supported cases.
  Assembly references retain their saved paths when names repeat. Remaining reader, search and
  joint differences are tracked in the roadmap.
- Replaced filename-dependent regression cases with synthetic records and geometry. Clean-room
  findings use independently examined files and public format specifications.

#### Added
- **`sw2sc-linked`**: an assembly as a folder of linked SolidCraft files, one per part and one per
  (sub)assembly, with SolidWorks' tree and names. Parts placed in several configurations get a
  file, and the right solid, for each. The result is opened again and compared with
  SolidWorks' placements.
- `sw2sc-linked` finds a placed configuration's solid by the configuration's name (the id an assembly saved can be
  out of date) and checks its size against the box SolidWorks saved.
- `sw2sc-linked` counts parts it couldn't carry over (refused by SolidCraft, missing, unplaceable, or of an
  undetermined configuration) as not matching, notes them, and exits with code 2.
- **Draft** (`moDraft_c`) of one face comes across as SolidCraft's draft: its angle from its angle
  parameter (or KeyWords' D1), the neutral face and the face it tilts from its face references
  (each a group naming the face by the sketch entity that swept it, then its neighbours; the
  neutral face's group first). The rebuild tries each flat face of the body so far that meets
  another at a right angle, tilted about where they meet, pulled either way along the other's
  normal. A draft of several faces stays to be done.
- **Convert to sheet metal** (`moSolidToSheetMetal_c`) comes across as
  SolidCraft's sheet.convert of the body so far, with the part's sheet metal settings. Its bends'
  edges come from the bend records that follow it (one edge each, read as a fillet's: two faces,
  then the faces at its ends) and are found as a fillet's are, each bend on an edge of its own
  between two flat faces; the sheet is followed out from the face most of them stand on (from a
  flange, a seam can close a ring), inside the solid's faces or outside them. Its rip sketches
  (the sketches just before it that no feature takes as its profile; one whose lines each a
  sketch with fewer lines has too is left out) first split the faces each of their lines runs
  across from edge to edge (split_face), as SolidWorks rips them. Where a bend's edge can't be
  read, the body is first taken as it is (sheet.recognize, for a body bent already), then each
  straight sharp edge of one of the largest flat faces is tried as a bend. Before it, the
  search's volume bounds are off. A base flange after it is a tab on the converted sheet. An
  edge flange on it names faces the conversion made, which the design's face names don't carry:
  the rebuild tries each straight edge between a flat strip across the sheet (as wide as the
  sheet is thick, as long as the edge) and a larger flat face square to it, the longest first,
  those as long as its profile sketches are wide where they are known.
- **Delete/keep bodies** (`moDeleteBody_c`) comes across as SolidCraft's
  remove: which bodies it removes the rebuild finds (each body so far, or all but one where
  there are more than two). Before it, the search's volume bounds are off.
- **Hole Wizard slots:** their placement sketch holds each slot's centre line, the name its width. Each now comes
  across as a cut of a slot outline round that line (two lines and two half circles, the line
  construction), as deep as the hole or through; lines there that meet others (a chain placing
  the slot from the origin) are helpers, made construction too. They were holes at stray sketch
  points, which on sheet metal reached into a bend and sent the search off onto wrong flanges (5
  of 245 parts so far, each stopped at a tab or a sketched bend after it). Where the placement
  sketch holds only points (a point for each slot, no line through it), the slot's length comes
  from the Hole Wizard's own data (after two empty strings and a 1), overall or centre to
  centre as the instances that follow it show, and each slot is centred on a point no line ends
  on, along the line through it or the sketch's x axis. Where a 0 stands for the 1, SolidWorks
  builds a round hole at each point (its cut list counts them so), and so does the converter. A
  Hole Wizard slot or hole whose cut
  takes nothing from the solid is on the wrong plane and no longer passed over as a feature that
  adds nothing.
- **Thicken with no thickness** (`moThicken_c` whose KeyWords show no dimension: the volume a
  closed surface bounds) comes across as SolidCraft's stitch of the surface
  into a solid, then a combine with the solid: cut or join, and which body is which, the rebuild
  finds. A surface thickened by a thickness is not converted yet.
- **Sheet metal:** the part's sheet metal settings
  (`moTemplateSheetMetal_c`: thickness, bend radius, K-factor from KeyWords; the body's own
  thickness where its `moSheetMetal_c` overrides it) become the design's sheet metal rule; a
  base flange (`moSMBaseFlange_c`) comes across as SolidCraft's contour flange (open sketch) or
  base flange (closed outline), a later one on the sheet as a tab; an edge flange
  (`moEdgeFlange_c`) as SolidCraft's edge flange, its height and angle from KeyWords and its edge
  from its bend's face references. The bends a flange makes, the flat pattern, its sketches and
  the edge flange's profile sketch are kept in the tree as absorbed. The rebuild check tries the
  contour's direction and side, the plate's side, and the edge flange's edge, position and bend
  direction. A cut with no depth in a sheet metal part is also tried at the sheet's thickness.
- **Ellipses in sketches** come across as SolidCraft's ellipse (centre, end of the major axis,
  minor radius); a part of one as the conic pieces SolidCraft keeps a trimmed ellipse as (a
  quarter turn each at most), the shorter way between its ends. Only the points on it list an
  ellipse's handle; its centre and the ends of its axes are found among the sketch's points (a
  centre with two pairs of points opposite across it at right angles, through the points on
  it). A handle tag not known in a sketch (the class brought in inline in an earlier one) is
  taken as an ellipse's where its points fit one. A line along an ellipse's axis through its
  centre is its axis, construction.
- The import report says where a rebuild got no further, where no whole build came about
  (`details.rebuild.stuck`: the furthest feature tried and the error SolidCraft gave it most
  often, or that it built but never as the part). `SW2SC_BUDGET` (seconds) shortens the search
  for surveys; `SW2SC_TRACE_SKETCH=1` prints each sketch point's handles as read.
- `dump_keywords` example: a part's KeyWords XML, or one raw stream, for studying a feature.
- `dump_refs` example (`features::read::feature_refs`): the face references a feature's records
  and those of its bends and profile sketch hold, with their class names.
- `SW2SC_TRACE=1`: the rebuild search prints each partial build (volume and box, or why it
  didn't build) on stderr, for following it on one part.
- Edge flanges on several edges: the references come in groups of four (sheet face, face at the
  edge, the two faces at its ends); the flange's edges are the groups written more than once.
  A plate's side is the n-th curve of its sketch. Where the stream doesn't define the reference
  classes, every outer edge of the sheet the references name most is tried.
- **Properties and material** (`props`): the custom properties (`docProps/custom.xml`, and the
  first configuration's own over them) as the part component's free properties, those SolidCraft
  has a field for (part number, description, revision, finish) by the names templates commonly
  use (`Artikelnummer`, `Part Number`, `Benennung`, `Description`, `Revision` …); the material
  from `swXmlContents/MATERIALTREE` (UTF-16) as a material of the design with its density and
  colour, assigned to the part's bodies, so mass and bills of materials come out right; author
  and dates from `docProps/core.xml` in the import metadata. Placeholders (`<nicht festgelegt>`)
  are left out. Every part gets them, rebuilt or not.
- `convert_one PART [DESIGN.json]` writes the design too.
- The rebuild search keeps what each design evaluated to (and its edges and faces), so a
  partial design built again for another way of a later feature isn't sent to SolidCraft
  twice; `SW2SC_TRACE` reports how often. It stops early where a feature was refused as "not
  supported yet" 40 times and never built (the report's `gave_up` says which and why).
- **A sheet metal part whose tree doesn't rebuild is recognised as sheet metal**: its solid
  gets SolidCraft's `sheet_recognize` with the part's own rule (thickness, bend radius,
  K-factor), so it has its flat pattern, bend table and DXF; its flanges aren't editable
  features. Kept only where SolidCraft builds it without error (a body of two thicknesses, or
  one its kernel can't split into panels, stays a plain solid).
- A fillet in a sheet metal part whose edges aren't read (the stream doesn't define its
  references' classes) is tried as a break corner is, on the corners through the sheet's
  thickness; its radius is read from KeyWords' D1 (`R10`) where its records name no length.
- Break corner candidates: the outline's corners (edges between faces of the sheet's own
  flanges) come before those of cut-outs, which a large radius doesn't fit.
- A linear pattern's second direction is also tried back along the first (a row both ways from
  the seed).
- A record named as a dimension (`D2`) that KeyWords lists only as a dimension is no fillet: kept
  as absorbed.
- A sketch on a plane offset from one of the planes through the origin is also tried with the
  offset in the plane's own axes (a plane 147.5 mm off the right plane was placed 147.5 mm along
  z). Not sheet metal only.
- German Hole Wizard countersinks: `Senkdurchmesser`, `Senkwinkel` (numbered, with the side:
  `Senkdurchmesser2 (Oben)` is the near side's; the far side's isn't built).
- A linear pattern of cut-outs is tried along the axes in its seed's sketch plane only (12 ways
  instead of 30); a fillet in sheet metal whose edges match none of the design's is tried on the
  sheet's corners.
- Unfold / fold (`moUnFold_c`, `moFold_c`) as SolidCraft's unfold and refold (experimental: none
  of the parts tried rebuilds yet); the box check is off while the sheet is unfolded.
- **Break corner** (`moBreakCornerFeat_c`): KeyWords' `R<value>` a round, a plain value a chamfer;
  its corners, mostly all those of a face, are found in the rebuild among the edges through the
  sheet's thickness: all of them, then those not next to an arc, then each alone.
  On an outline of up to 8 corners, also the two corners at the ends of one side (a plate
  rounded at one end), after the outline's corners each alone, so designs with several break
  corners aren't slowed down by them.
- **Assemblies (first version):** the plugin opens `.sldasm` files (entry `open-assembly`, with
  the `input_folder` permission to read the parts beside the assembly): its component tree as
  components and occurrences where SolidWorks placed them, each part's solid as an import feature
  with its properties, and its own coincident, distance, parallel and concentric mates as joints
  on the faces they name, with their state, distances as parameters. Parts a joint holds come
  loose, the first stays grounded; if the joints would move a part, every part stays grounded.
  Linear component patterns become SolidCraft component patterns (count and spacing as
  parameters); a mate on a part inside a subassembly holds the subassembly as a rigid group of
  its parts. Not yet: patterns in two directions or circular, subassemblies placed more than once
  or nested deeper with mates into them, mates on reference planes.
  Slot mates become pin-slot joints (the pin's axis, the slot along its wall or from its round
  end; a slot held at a distance keeps its slide). A mate whose record holds one side takes the
  other from the instances it names, a distance's from its value.
- **Mate kinds fixed:** a mate's class is now found from the order the classes come in and the
  mates' tags (the object count in the stream drifts by hundreds), with the mates' default names
  to break ties: 9426 of 9427 mates in a 436-assembly sample get the kind their name says, 9420
  by the order alone (before: 7680). The plane and cylinder records are looked for far enough
  below the drifting count (concentric mates with both sides read: 1224 → 1901).
- **More mates as joints:** angle and perpendicular mates as angle relations (the angle a
  parameter); a cylinder's axis on, off or tangent to a plane as a line-on-plane relation;
  lock mates as rigid joints. Parts renamed or replaced after their mates were made are found by
  their name without a drawing-type prefix, else by their faces.
- **Joints on faces with holes:** placed at SolidCraft's face centre (the centre of what the
  outer boundary encloses), found from the face's edges; before, they came out millimetres off.
- **The check that no part moves** compares each body; where joints move parts, the culprits are
  searched on a stand-in of small cubes (no rebuild per check), and a joint that holds there but
  not on the faces keeps its place on frames instead of being dropped.
- **Component patterns** of a component placed elsewhere too, or with several seeds, each
  checked on its own; circular component patterns (axis from the copies' turn).
- **Part number and description** (Benennung) of subassemblies and of the assembly itself.
- **Colours:** a part without a solid named for a RAL colour (`RAL 7016 - Anthrazitgrau`,
  `Farbton - RAL 1003 Signalgelb`), which SolidWorks assemblies place to say how they are
  painted, becomes the `finish` property of each component it is placed in (the design's
  metadata where it is placed in the design itself), and the design's metadata lists the
  colours; it is no longer reported as a part without geometry.
- **Parts outside the assembly's folder:** a part not found that SolidWorks saved outside the
  folder of the assembly being imported (bought-in parts kept beside it) is reported apart, with
  the folder it was saved in (`part_outside`): an importer reads only the assembly's folder and
  below. Parts the data doesn't hold are still `part_missing`. The plugin looks for such a part
  below the assembly's folder under the saved path's last folders, longest first (saved as
  `…\bought\maker\a.sldprt`: `bought/maker/a.sldprt` in it), before its name alone, so a
  copy with the bought-in parts put inside the assembly's folder opens whole, a name found twice
  included. (An assembly and its parts are often saved in folder trees that share only the
  drive, so the path from where both meet doesn't do.) Example `dump_tree_files`.
- **Large assemblies in the plugin:** only the streams the conversion reads are unpacked; the
  parts' STEP is written to 12 significant digits; a design too large to evaluate whole
  (SolidCraft stages at most 256 MiB) is checked on the stand-in, its joints on frames; the
  joint checks stop after four minutes; the manifest asks for 4 GiB and 10^13 fuel. Component
  patterns are always checked on the stand-in. A design whose rebuild takes minutes (large
  bought-in parts) goes to the stand-in at once and gets one check whole, where there's time
  for it; where there isn't, or the time ran out, the joints the stand-in has checked are kept
  on frames (before, all of them were left out). The plugin's time is its clock's where the
  clock is granted (before, each evaluation counted a second at least, and the whole data set's
  hundreds of quick ones left no time for its joints' check: none were taken). A mate with both
  sides in one subassembly (which stays rigid) is no longer a joint of a placement with itself.
- **Assembly mates (first step, not used in conversion yet):** `mates::read` reads an assembly's
  mates from `Config-0-MatesList`: kind, name, the instances and faces on both sides and their
  geometry (plane or cylinder, in the assembly's frame), from which the offset and which way the
  faces look follow. Example `dump_mates`; `dump_records` takes another stream (`SW2SC_STREAM`).
- **Rebuild report:** where whole designs built but none matched, `rebuild.refused` names the
  feature SolidCraft refused most often as not supported yet, and how often.

#### Fixed
- A torus whose tube crosses its axis (an apple or lemon shape, as a domed or barrelled face has) is
  now written as that shape alone, not the whole tube, on which SolidCraft left faces out and opened
  the stored solid as surfaces. Both converters.
- A part of a ring whose cross-section is a spline now gets the seam edge its face needs. SolidCraft
  left such faces out and opened the stored solid as surfaces. Plugin converter.
- An edge along a closed intersection curve whose chart ends microns from where it began no longer goes
  the long way round it, which left a face out and opened the stored solid as surfaces. Both converters.
- An intersection edge whose chart is a few points far apart is now put on its surfaces. It was drawn off
  them, the face it bounded was left out and the stored solid opened as surfaces without a volume. Both converters.
- Work with SolidCraft 0.69: it now notes that a cut removes all of a body, which the plugin took
  for a failed check, so every part arrived as its plain solid.

- Take a sweep's path from its sketch's own chain of curves, so another line in the sketch no longer breaks
  the path. Both converters.
- Require geometric evidence for rebuilt solids after metric agreement. Rank ambiguous sketch
  frames by reference edges and try recorded hole placements before singleton point sets.
- Measure the two volumes a rebuild and the saved solid leave of each other within 1e-5 of the
  part's volume, not the 0.1 % its totals are compared within: a solid measured against itself
  leaves a few 1e-7 at most, while a small slot, notch or hole missing or elsewhere leaves 1e-4
  and more, and passed. The volumes themselves must agree as closely: a boolean that leaves
  nothing where the volumes are apart has missed the difference.
- A rebuild whose totals, box and centre of mass agree but whose shape doesn't now says so, with
  the volume and area gaps to four places, instead of "close but not within 0.1 %" at +0.00 %
  (Rust converter; the Python keeps the old note).
- Match angular sketch dimensions across reversed line orders and rays. Require unique parallel sources for sketch offset partners in Python and Rust.
- Recover a missing construction line for line-distance dimensions when two independently dimensioned symmetric pairs establish the same midline. Both readers apply the same checks.
- Retain independently verified straight 3D sketch segments when an unrelated point record is damaged. Lines named by a damaged record remain unresolved.
- Prefer a body-move transform after a preceding frame and skip non-finite candidates in both readers. Preserve a sole one-metre translation when its meaning is ambiguous.
- Restore the original Rust curve mapping after repeated dimension handles and support Python reader and writer imports in either order.
- Distinguish line-directed Move Face records from offsets, exclude the direction reference from selected faces and try bounded orthogonal planar translations. Unmatched complete solids remain pending.
- Retain inverse-translation alternatives for recorded sketch rotations in Python and Rust. The full rebuild check decides which frame to use.
- Recognize a recorded official SolidCraft release when its executable hash and tag match the clean checkout. Discover portable release layouts alongside configured and installed CLIs.
- Prefer a SolidCraft CLI that matches the checkout version and flag builds from a different checkout as stale.
- Retain uniquely paired sketch offsets along open paths with straight end caps in Python and Rust. Successfully written offsets are no longer reported as skipped by Python.
- Evaluate a feature prefix without solving later sketches, so later sketch failures cannot block earlier face searches.
- Retain distinct source face references for offset Move Face operations and try bounded planar candidates in Python and Rust. Unmatched rebuilds remain pending.
- Try the named extrude operation first when its recorded class disagrees, while retaining the class operation as a fallback.
- Try bounded analytic curved-face candidates for explicit surface ends and preserve the recorded offset as a model parameter.
- Match sheet-metal base flange and flat-pattern record handling across Python and Rust.
- Recover older point and line sketch dimensions when their short references and saved measures agree.
- Recover a uniquely measured circle or arc dimension in Rust when its handle is unresolved, matching the Python writer.
- Try planar draft sides and a neutral end from different earlier extrudes, including blind extrude ends that have been consumed by later features.
- Try the exterior of a divided straight-line sketch and bounded planar draft selections from the same earlier extrude. Both remain subject to the full geometry check.
- Recover inherited fillet edges where a cut meets an earlier side, reject unchanged cuts, and search alternative sketch frames. A checked layout now rebuilds with its editable feature tree.
- Match shifted sketch relation handles across Python and Rust using the sketch's geometric evidence.
- Try recorded non-origin hole placements when a placement sketch also contains an origin.
- Keep unresolved features and incomplete sketches out of the completed rebuild count.
- Recover named plane records when class numbering drifts and retain verified 3D sketch line handles.
- Exclude construction and unverified segments from 3D sketch wires using their segment records.
- Restrict unnamed imported-body partitions to standalone imports without later modeling operations.
- Recover uniquely measured point-to-line dimensions and retain variable-fillet record evidence.
- Resolve point, parallel plane and offset extrude ends from the saved references (issue #5).
- Rebuild planar up-to-next cuts and reject mirrored candidates with a different centre of mass (issue #7).
- Read thin-cut thickness from the feature record and leave missing thickness pending (issue #8).
- A sketch on a face whose axes as read put all its points beside the part, and turned half
  round at most a quarter of them, goes on the face turned first (slots in a side wall landed
  above the part). The search's fillets stop when the time is up, so the second pass on a solid
  copy of the sheet gets its share.
- Patterns leave out the copies the file says to skip: the reader takes them from the pattern's
  item records (steps along each direction) and the pattern gets SolidCraft's `skip`; a row
  both ways split in two keeps them on each row. A circular pattern is tried with all its copies
  first, as such a record was seen where all are there.
- Sheet metal parts: a fillet SolidCraft won't keep in the sheet (one that adds material at an
  inside corner, up to a bend or a seam), and a pattern of cuts it refuses across a bend, are
  built on a solid copy of the sheet, as cuts already were; the part is recognised as sheet metal
  again after it.
- Mirrors and patterns copy what their record lists; before, that was guessed from the features
  built so far. Tabs and edge flanges, which SolidCraft's own mirror and pattern don't take, are
  copied as features of their own.
- Sheet metal parts: a cut's side and start, and its depth where the file shows none, and the
  edges of a fillet are tried first where the build keeps most of the part's own edges. A tab
  over a bend that a cut took away is built as a block on a solid copy of the sheet.
- A row both ways from its seed that SolidCraft fails on as one grid is built as two rows, the
  second named after the first with "(back)".
- The time limit of the search moves on while it gets further, to at most twice the budget: a part
  of a hundred features was given up just before its end.
- Equal holes read with each other's centres get their own.
- Edge names of a part placed in an assembly are renumbered wherever they carry a feature number.
- A circle's or arc's centre is taken from the file's own count of the curves each point is the
  centre of, where the point taken by number has none (holes at the ends of a centreline were
  read far too large).
- Sheet metal parts: a base plate is tried first on the side of its sketch where its faces match
  the part's, a fold first the way that stays nearer the part's box, a tab first on the plane
  that puts its outline along the part's edges. A cut ending inside a bend is also tried on a
  solid copy of the sheet, and that second pass gets more of the time.
- A sketch point stored with no position, which a symmetric relation places, is placed where the
  relation's handles aren't named as points too (two other pairs then have to show the same axis):
  a rectangle's corner was left at the origin, and the cut using it had no closed profile.
- An edge flange standing on a tab finds its edge: SolidCraft names a grown tab's faces after the
  panel it grew into, so where no edge is found by name they are looked for by shape.
- **Sketches on a face parallel to Front, converted sheets the wrong way round, and cuts across
  bends (Rust converter):** a sketch on a face parallel to the Front plane keeps its height where
  the file's record numbering drifts (it was put at z = 0; 25 of 424 surveyed parts). A solid made
  sheet metal is no longer taken for its mirror image, which has the same volume, area and box:
  the edges whose sheet lies on the part's own faces are tried first. A cut SolidCraft refuses on
  sheet metal (across a bend, or leaving walls not square to the sheet) is tried in a second pass
  on a solid copy of the sheet, as SolidWorks cuts it, and the body made sheet metal again
  after it. A part that needs all three now rebuilds, where it had 4.5 % too much material.
- **Holes and tabs sketched off their place, an edge flange naming an edge too many, and the
  corner relief (Rust converter):** a hole sketch whose origin was read off along its face is
  now also tried moved so its points land on the axes of the saved solid's holes of that
  diameter in that plane. A tab is tried moved first when the move puts more of its lines on
  edges of the saved solid than it has unmoved, and two lines are now enough. An edge flange
  that names one edge more than walls follow it (one absorbed single bend per wall) is tried
  first without each edge in turn. A sheet rule with a corner gap now asks for SolidCraft's
  tear corner relief: its default notch removed material where SolidWorks closes the corner.
  The part drawn this way now rebuilds from its 26 features.
- **An edge flange's corner gap, and a tab sketched off its place (Rust converter):** an edge
  flange's gap where its flanges meet at a corner (KeyWords' `D8`) is now the sheet rule's gap
  (SolidCraft keeps one gap for all corners: the first edge flange's that lists one), so two
  flanges meeting at a corner reach each other as in SolidWorks (with SolidCraft's default they
  ended almost 8 mm short). A tab whose sketch lies in the right plane but off its place (the
  sketch's origin read 36 mm off along the plane) and overlaps another panel is now also tried
  moved in its plane, by the moves that put three or more of its lines on edges of the saved
  solid. The part drawn this way gets from feature 29 to 37 of 120.
- **Sheet metal with sketched bends on an extended plate (Rust converter):** an extrude on the
  plate's edge, one sheet thick, standing out from it, where sketched bends follow, is now built
  as a tab on a sketch of its outline in the sheet's plane (SolidCraft keeps an extrude out of
  the sheet, so a bend on it was refused; F-055). A sketch point written with no position, which
  a symmetric relation places, is now put as its partner's mirror about the relation's line. A
  tab drawn on the face its record names is also tried turned half round there. The seven
  parts drawn this way now fold all their bends and stop later, at a cut across a bend that
  SolidCraft doesn't support yet, or out of time.
- **Solids made sheet metal: a thin extrude's second direction, partial edge flanges, tabs on a
  turned plane (Rust converter):** a thin extrude's second depth (KeyWords' D2) is now built as
  SolidCraft's second side, so its walls meet the next ones as in SolidWorks (without it they
  stood apart, and SolidCraft's Recognize dropped one of them unnoticed). A Recognize that
  keeps less than nine tenths of the body is tried after the fixed faces and bends, not first.
  In a solid made sheet metal, an edge flange with one profile sketch is looked for first on
  the edges along the profile's sides, set back from each end as far as the profile is; a
  tab's sketch is also tried turned half round there, and a tab that doesn't build on the
  plane the search gave it tries its sketch's other planes on the spot (where a cut after it
  trims it, four sides on the part's box are enough). The four parts with a 30 mm offset flange
  now build up to a cut across bends, which SolidCraft doesn't support yet.
- **Edge flanges with an offset, and tab sketches with stray points (Rust converter):** an edge
  flange's offset (KeyWords' D6, beside its height D7) is now passed on as SolidCraft's flange
  offset, tried first, then without it. A sketch's planes turned half round about their normals
  are now also tried where they keep just the points its profile is drawn through on the part
  (points brought in from other parts' edges may lie far off it). The tab part drawn in an
  assembly now builds its first two tabs (it stops at the third, behind a cut across bends
  SolidCraft doesn't support yet); four parts with an offset flange now get past their chamfer.
- **A part drawn in an assembly built in the wrong plane (Rust converter):** where a sketch has
  references outside the part, SolidWorks may write its plane's reference again after them,
  before the part's next feature, with the plane's rotation (its axes as the matrix's columns);
  that plane is now tried too. A sheet metal part whose base was built on the front plane, where
  SolidWorks has it on the right, now builds its base and first flange in place (it still stops
  at a cut across a bend, which SolidCraft doesn't support yet).
- **Rounds on a tab's corners and on an edge flange cut by slots (Rust converter):** a tab's face
  past the end of the flange it lies on, and the flange's end it carries on, are now read as two
  sides of the tab; a tab built as one tab per outline is found under each of its parts; and for
  an edge flange's end, edges on the whole end come before the walls a cut through its far edge
  leaves (SolidCraft numbers them as pieces of the end). The sheet metal part whose last round
  stopped it at 0.1% now rebuilds from all its features.
- **Chamfers and rounds on edge flanges, narrow edge flanges, a pattern after a mirror (Rust
  converter):** SolidWorks draws an edge flange's outline and gives it the sheet's thickness, so
  in its edge lists the flange's two sheet faces are its start and end and the faces at its ends
  and far edge are sides, each named once for all its panels; the converter took them the other
  way round and chose the long edges of the flange for a chamfer meant for its 3 mm corner edges.
  Base plates keep their faces as before. A face a chamfer has cut is now looked up as that
  chamfer's, so a later round can name it. An edge flange whose profile is narrower than its edge
  is now also tried set back from both ends by the difference, and a pattern right after a
  mirror is also tried with the mirror included. The sheet metal part that stopped at its chamfer
  now gets to its last rounds (0.1% too much material, one round SolidCraft can't build on the
  chamfer's creases).
- **Edge flanges on the wrong side of their edge, tabs on two faces (Rust converter):** an edge
  flange with its material inside the edge, outside it or its bend outside has the same volume,
  and the search took the first of them whose box fitted as well as any; a tab drawn on the
  flange later then found no face in its plane. Where several fit the box equally, those whose
  flat faces lie in fewer planes the part's own solid has no face in now come first. A tab whose
  outlines lie on two faces in one plane (one on each side flange) is refused by SolidCraft,
  which takes them all to one face: where it says so, the tab is now built as one tab per
  outline.
- **A coil whose turns touch (Rust converter):** the nearest point on a B-surface was looked for
  from the nearest point of a grid only, which where a surface comes close to itself can lie on
  the other sheet; an edge cut from the coil then went over to the next turn between its points,
  and the body was read as surfaces. While points are moved onto an intersection, a foot less
  than a grid cell off its point is now also looked for from up to three other starts within
  reach, and the nearest is taken.
- **Stored solids with a horn torus (B-045, Rust converter):** a torus whose tube touches its axis
  is no STEP toroidal surface and was sampled over the whole tube, closed both ways, which
  SolidCraft fails to seam. It is now its profile circle spun about the axis, exact. (A spindle
  torus, its tube crossing the axis, stays sampled: written exactly, an open body that has one is
  not imported at all, and sampled over one side of the axis it gave other volumes.)
- **A hook at the end of an approximated edge (Rust converter):** an edge on a curve approximated
  through samples could end on a sample, all but (or close where its samples start), and the
  interpolating spline swung out up to a millimetre between the two points. Such a sample, within
  a thousandth of the mean spacing of the end, is left out before fitting.
- **A part with copies of the same name in several folders could come from the wrong one (Rust
  converter, test tool):** `convert_asm` looked its parts up by name alone and took the first copy
  below the assembly's folder, which can be an older copy in a subfolder. It now looks first at
  the path SolidWorks saved for the part, as the plugin does; both share `lookup_paths`.
- **Stored solids that arrived as open shells (B-045, Rust converter):** the STEP written from a
  part's Parasolid solid had faces SolidCraft could not close. A swept surface with a line, circle
  or ellipse section is now a STEP extrusion, and one with a B-spline section a B-spline surface,
  exact and of degree 1 along the sweep, over the face's extent; both were sampled before. A spun
  surface whose profile is a circle about a point on its axis is a sphere, and one with a circle
  clear of the axis a torus, each facing the way Parasolid's normal does; other profiles give a
  surface of revolution, and only a face with two loops round the axis (a band, which SolidCraft
  does not take on such a surface) is still sampled. SP-curves on spun surfaces had u and v
  swapped. An intersection edge's chart is refined (closed charts too) and the edge snapped onto
  both surfaces until no sample is off by more than 0.00001 mm; an interpolant that swings out
  between its points is not taken. A tolerant edge takes the SP-curve on a free-form face where
  there is one, and between two analytic faces is snapped onto both, by no more than twice its
  tolerance; a ring taken from a negative fin is turned round. Blend surfaces get rows by their
  radius, checked only where the row is on the face, and the closest point on a B-spline surface
  starts from a grid as fine as its control net. Of the 1221 bought parts' solids in the sample
  machine, open bodies went from 101 to 26: 72 parts with an open body are closed, as are 5
  SolidCraft failed to read, and none that was closed is open. One part's volume was one torus too
  large before.
- **More stored solids closed (B-045, second part, Rust converter):** a periodic B-spline surface
  is written clamped (its knots ran past its domain) and is evaluated round its period. An edge
  Parasolid stores twice, once on each face (two laminar edges), is written once. A ring edge (a
  loop with no vertex) gets its vertex at the angle the face's other loops have theirs, round the
  axis, or round the tube of a torus, carried on from face to face; SolidCraft needs every loop of
  a face winding round its surface to have a vertex at one angle. Where two faces want a ring's
  vertex at different angles, the ring is written as arcs between vertices at both. A tolerant
  ring takes the SP-curve on its face of revolution, and an approximated ring is closed exactly.
  With SolidCraft 0.60.1, open bodies in the 1221 bought parts' solids went from 24 (in 18 parts)
  to 13 (in 7); no volume changed and none closed before is open. Of 424 parts, 373 rebuilt (371
  before, two that timed out then).
- **Stored solids: blends on swept surfaces, offsets, nearly closed curves (B-045, third part,
  Rust converter):** the foot of a point on a swept surface (unbounded along the sweep) is found
  along its section, so a rolling-ball blend on one is built exactly again instead of fitted
  (the fit was 0.35 mm off). A tolerant edge no longer takes its SP-curve on a blend, which can't
  be evaluated there (its faces were left out). An offset of a swept surface is bounded like the
  swept surface; an offset of a B-surface is sampled over the face's extent, past the surface's
  domain where the face reaches there, three samples a control point. A closed edge on a
  B-spline whose ends lie a little apart is closed onto its vertex. Of the 1221 bought parts'
  solids, 5 more parts closed and 6 of the 7 that ran past 300 s now read in time (4 closed);
  none worse, no volume changed. Of 424 parts, 373 rebuilt (373 before).
- **Rebuild check by centre of mass too:** a rebuild now also has to put the part's mass where
  the solid SolidWorks saved has it (within 0.1 % of the part's size). Corners rounded at the
  wrong end of a tab left volume, area and box as they were and passed before.
- **Part number and description in assemblies:** besides the part's component, they're written
  to the design itself, which is what SolidCraft takes along when the design is placed in an
  assembly (its parts list showed none before).
- **Loss report items SolidCraft refused** (plugin): an item without a message (a sketch kept
  in the tree with no reason given) made SolidCraft refuse the whole import. An empty message
  now takes the title, and every field is cut to the length SolidCraft takes.
- **Parameter names starting with a digit** (a chamfer named `30x45°`): written with a leading
  `_`, so an expression reads them as names, not as a number and a name after it.
- **Class count drift** (`archive::records`): where the count of objects drifts, the class an
  object belongs to is taken from its name where it can be (objects of one class share a name
  stem, `Base-Flange1`, `Base-Flange2`), and every class brought in since the last one an
  object confirmed moves with it; before, the class nearest in number moved, often the wrong one
  (a tab read as a sketch bend, a flange's references in classes not known). Records named as a
  dimension that KeyWords doesn't list as a feature are no longer taken for features. The feature
  type KeyWords gives a name counts as well, so a fillet named `R8` and one named `Fillet1`
  are one class; and a named object under a tag the count gives a class that never shows names
  (a fillet's `edgeRadiusObject_c`), whose type is an earlier class's, also corrects the count.
  `SW2SC_TRACE_RESYNC=1` prints each correction.
- **Edge flanges on a tab:** the edge they stand on is read (a tab is a plate of its own, and its
  references may name the side before the sheet face).
- `dump_records` example: a part's feature stream records with their numbers as the reader
  counts them (with `SW2SC_NO_RESYNC=1`, without the corrections for drift).
- **Closed corners** (`moCornerFeat_c`) no longer stop a part being rebuilt: they come across as
  SolidCraft corner joins (`sheet_corner_join`, 0.1 mm gap) between the bends that meet at a
  corner, the rebuild check choosing which, butt or overlapping, and which flange covers. Their
  gap and kind aren't read from the file. SolidCraft closes a corner a little differently
  (SolidWorks carries the bends past the plate's edge), so a part whose corners decide its match
  can still miss it.
- **Memory:** the rebuild search built every combination of sketch planes up front (8 planes a
  sketch on a face; 11 such sketches give 8.6 billion), and the converter took 12 GB to over
  100 GB until the machine ran out of memory. The combinations are now made one at a time.
- **Rebuild search, crashes:** a sketch sharing its name with another one with fewer planes,
  and an extrude on an imported body that is first among the features built, stopped the
  converter with an index out of range.
- **Sheet metal parts without a template** (older files) were not rebuilt at all: their only
  settings are in the body's first sheet metal feature, which is now the part's rule (thickness
  and bend radius).
- **Rebuild search, sheet metal:** a plate on either side of its sketch has the same volume and
  area, so the second side counted as tried already; the box now counts too. A base flange's and
  an edge flange's options (which side, bend inside or outside, up or down) are tried in order
  of how many sides of their box lie on the part's, not in a fixed order.
- **Rebuild search, sketch planes:** where every plane read for a sketch puts its points outside
  the part (a cut's outline reaching past it), the plane they lie nearest on comes first; before,
  the first plane read, here 350 mm off, so the cut never reached material.
- **Cuts with an open profile.** SolidWorks cuts one side of a sketch that is a single open
  chain with its ends on the part's outline; SolidCraft needs a closed profile. Such a sketch is
  now closed for its cut: each end carried on far past the sketch along the chain, then round
  on one side, the side chosen by the rebuild check. A closure that cuts nothing isn't taken as
  a feature that adds nothing (it is on the wrong plane). The closing lines are fixed, not tied
  to the part's outline.
- **Slots in sketches.** A straight slot's end arcs and an arc slot's arcs list a handle tag the
  sketch doesn't know; they were left out and the cut's sketch had open ends. A tag whose curves
  each have two ends with a sketch point equally far from both, most ends shared with other
  curves, is now read as arcs. An arc's centre is the point its neighbours name (a line from an
  end to it, or a neighbouring arc tangent there), also where that point is already another
  arc's centre (concentric arcs). Construction records are matched to curves by their ends as
  well as their ids, and arcs can be construction now (an arc slot's centre arc).
- **A circle's centre from a relation is checked against the circle dimensions.** Where the
  centre a coincident relation gives makes a radius none of the sketch's circle dimensions
  has, the one point at a dimensioned radius (within 1 %) is taken: a 17 mm hole was cut as a
  half disc of 75 mm radius about the origin.
- **Two circles an equal relation ties are given one radius.** Where the centres read make them
  differ, the one circle with a single other point at the other's radius (not a centre, off the
  sketch's lines where it can) is moved there (Rust converter; the Python to follow).
- **An edge flange whose references don't name its edge stands on as many edges as it has
  profile sketches.** Each profile sketch is as wide as its edge is long; the rebuild check
  tries the sheet's edges of that length first (within 0.5 mm or 0.1 %). It tried one edge
  of any length, so a flange on two edges was built on one, and the holes cut in the other
  cut nothing (Rust converter; the Python to follow).
- **A fillet whose edges SolidWorks names one too many is rebuilt.** Where no edge set
  matches all the edges it names, each one is left out in turn: SolidWorks keeps the edge of a
  corner a cut before the fillet took off whole. The sets that number a sheet's sides as its
  sketch's region does (side n its n-th entity) come first, then, in sheet metal, the sheet's
  corners as before (Rust converter; the Python to follow).
- **A hole placed on a 3D sketch's points is drilled into the face they lie on.** The rebuild
  check tries each point alone first as SolidCraft's single hole (`points.single`), which drills
  into the face at the point, with each axis for its direction; then, as before, all points
  square to the sketch, on the plane whose normal leaves the points on the outside of the
  part's box first. A 3D sketch has a plane through its points for each axis, and the first
  drilled a hole in a 10 mm plate along the plate rather than through it, and a tapped hole in a
  shaft's end across the shaft (Rust converter; the Python to follow).
- **A Hole Wizard hole's drill diameter, depth and tip angle are read from KeyWords** where its
  records don't name them: the hole's own sketches (its `DissectableChildren`) show them by name
  (`Bohrerdurchmesser`, `Bohrungstiefe`, `Spitzenwinkel`). A tapped hole was drilled through
  all at the tap drill its name gives (6.75 mm for M8, not the 6.8 mm drawn) (Rust converter;
  the Python to follow).
- **A cut on an open chain is also closed along the line through its ends.** Its ends were
  carried on along the chain, which closes nothing where both leave it the same way: a half
  circle across a slot, cutting the slot off and keeping its round end, cut nothing (Rust
  converter; the Python to follow).
- **A linear or circular pattern is also tried on each of the last four cuts or holes alone,
  and on those cuts and holes without the rounds between them.** A tube with two rows of holes,
  each a pattern of one hole, was tried with the last hole or everything after the extrude only
  (Rust converter; the Python to follow).
- **A build past the part's box is also let through when a pattern or mirror of a cut, or a
  round or chamfer, is still to come.** Only a cut still to come let it through: a ring with
  four notches round its rim, the first a cut and the others a pattern of it, rounded after,
  never got past its first cut (Rust converter; the Python to follow).
- **An arc the file doesn't give a way round for is also tried the long way, and first.** An arc
  with no line along it at either end always ran the shorter way: a plate with a large round
  hole, drawn as one arc almost all the way round with a slot out to the rim, lost a small
  corner instead of the hole. For a boss, an arc whose long way reaches past the part's box is
  tried last (Rust converter; the Python to follow).
- **A pattern that only copies cuts no longer counts as adding material.** A build smaller than
  the part's box with only cuts, rounds and such patterns still to come was carried on, and the
  time went on it (Rust converter; the Python to follow).
- **A fillet's edges no longer include the seam between two pieces of one curve's face, and
  edges SolidWorks names that are gone are left out.** A fillet made before a cut that was
  later put in ahead of it still names the corners the cut took off: only one edge could be
  left out, and the seam of a round hole's two halves stood in for another. Now up to half the
  edges are left out where nothing in the part can be them, and after that every edge on a
  face that is gone at once (Rust converter; the Python to follow).
- **A fillet whose edges a fillet before it already names is kept suppressed** where none of
  its edges are left: it does nothing in SolidWorks either, and was put on one of the sheet's
  corners instead (Rust converter; the Python to follow).
- **A linear pattern's second direction is tried across the first before back along it.**
  Where a grid and a row both ways from the seed cut away as much, the row came first and the
  time went on what followed it, the grid never reached (Rust converter; the Python to follow).
- **A sketch line read with one end gets its other end from the sketch's points.** Where the
  record names only one of a line's points, the other is the one point no curve ends on: on the
  line's height or width where a relation makes it horizontal or vertical, else among the points
  marked as a curve's end. A profile left open by it is now closed; a line to a point that only
  a construction segment record ends on is a centreline (Rust converter; the Python to follow).
- **A cut whose name says boss is tried as a boss too** in any language the names are known in
  (`Aufsatz-…`), not only where it starts with SolidWorks' English or Russian name: a tab on a
  plate read as a cut (Rust converter; the Python to follow).
- **An "arc" with two ends and no centre in the sketch is read as a line** where no point lies
  as far from both ends: a rectangle drawn with SolidWorks' arc handles on its sides was dropped
  (Rust converter; the Python to follow).
- **A Hole Wizard's 3D sketch gives its hole points by their mark**: the points it marks as the
  holes' are tried first, then those with the sketch's other points. All of them taken as holes
  put a hole where the sketch only had a reference point (Rust converter; the Python to follow).
- **A chamfer with no edge set left is tried on the sheet's corners too**, as a fillet was: a
  plate's corners broken flat stayed sharp (Rust converter; the Python to follow).
- **A break corner with no edges read is tried on any two of the plate's corners**, after the
  two on one side: a notch cut off one end before the corners were rounded leaves the corners to
  round a face apart (Rust converter; the Python to follow).
- **Sketched bends (`moSM3dBend_c`) come across as SolidCraft's fold** (`sheet_fold`) along the
  line of the sketch before them, by the angle KeyWords gives and the bend's own radius where it
  has one (`R6`). The side that stays, the way it folds and where the line sits in the bend are
  tried; the sketch's plane is chosen as the bend is made, the one that puts the line on a face of
  the sheet, and the plate's plane first where the bends' sketches lie on its faces. A part with
  sketched bends also tries its sketches' planes as far off along their normal as the file has
  them off the origin. Before the last bend, the part's box and volume bounds are not checked
  (Rust converter; the Python to follow). Not yet rebuilt in the sample: SolidCraft refuses some
  folds (a fold that cuts its panel into pieces on its fixed side), and other features of those
  parts aren't read whole.
- **A rebuild whose volume, area and box agree but whose centre of mass doesn't says so**, with
  how far it sits off, instead of "close but not within 0.1 %" at +0.00 %.
- **A sketch whose segment records run one curve id ahead of its handles** (record 1 is the
  handles' line 0) has its construction lines marked by that shifted id; the records' points
  aren't the sketch's there, so nothing else is taken from them. A line whose ends a drawn record
  gives is never marked (Rust converter; the Python to follow).
- **An edge flange's height is KeyWords' `D7`** where it lists one: an offset (`D6`) or gap
  (`D8`) listed before it was taken as the height (a 40 mm flange read as 1 mm). Its own bend
  radius (`D1`, `R3`) is kept and written to the flange (Rust converter; the Python to follow).
- **An edge flange with no height shown (made up to a vertex or a face) is measured**: the
  rebuild builds it 10 and 20 mm high (30 and 40 where 10 is below the least height its bend
  takes), and each side of its box that moves with the height gives the height that puts that
  side where the part's is; those heights are tried (Rust converter; the Python to follow).
- **An unknown handle tag whose curves all have two ends, most of them shared, is a line's**
  where it is the only one left and the sketch has no line read: its class brought in inline in
  an earlier sketch, a tab's outline was read as points only (Rust converter; the Python to
  follow).
- **An extrude's top or bottom face read as a flange's face**: an edge named `F2:side:l9|F2:top`
  took `F2:top` for a sheet metal flange's own face (a flange on a plate's edge has faces named
  so), so no edge SolidWorks names on an extrude's end face there could be found. A face named
  `F<n>:top` or `F<n>:bottom` alone is now read by what feature n is in the design: an end face
  unless it is sheet metal (Rust converter; the Python to follow).
- **A line read with one end whose other end is where the outline stops**: where several free
  points fit (a line between two arcs, converted from a model edge, with a point at its middle),
  the one at the end of a curve no other curve meets is taken (Rust converter; the Python to
  follow).
- **Profiles with holes and a helper line through them** (a line from a hole's centre, or from a
  tube's inside to its outside): since SolidCraft 0.57, a line or arc in no closed loop of the
  sketch keeps the loops it crosses from being holes, so a plate came out without its holes and a
  tube full. In a sketch only extrudes and base flanges from its loops use, such a curve that
  runs both inside and outside a hole is now construction; one that stays inside a hole, or
  crosses only the profile's own loop, is left as it is, since SolidCraft builds with it and later
  rounds name its faces; the design that stops at a round to find its edges does the same (Rust
  converter only). Six parts that SolidCraft 0.56 rebuilt do so again.
- **A build past the part's box at one side, with a cut after it** (a tab cut short at its end
  by a later cut and rounds): it went on only in the search's second pass, which a part with many
  ways for its bends never reached. On the part's box at five sides and at most a tenth of its
  size past it at the sixth, it now goes on at once (Rust converter only).
- **Hole Wizard holes at points that lie on each other**: a placement point and the end of a line
  placing it are one point, with the flags of both, and the placement point (one no line ends
  on) stands for them; the first of them alone decided, so a set of placement points could lose
  one of its holes (Rust converter only).
- **A base flange's sketch on the face of a part**: its planes are now tried first where a later
  sketch's face lies (a bend's sketch on the plate's face says where the plate is), so the base
  flange is no longer first built on a plane through the origin that later features miss (Rust
  converter only).
- **An edge flange on edges that end at rounds** (a plate's corners rounded before it): SolidCraft
  runs a flange on past the round to the sharp corner the edge would make with the next straight
  one, so no position gave the part's size (B-042). SolidWorks' ends where the round starts. At
  each end of its edges that meets a round on the same sheet face (where the flange's profile is
  as wide as the edge, or that isn't known) the flange now stops short by next to nothing
  (`start_setback` / `end_setback` 1e-6 mm: with any setback SolidCraft measures from the edge's
  own end), which end SolidCraft walks from first tried both ways, with a tear for its relief
  (SolidWorks cuts none there) and then the rule's. Where a flange's edges need different
  setbacks, each edge is a flange of its own (Rust converter only).
- **A fillet whose references don't come in fours**: where groups naming the fillet's own faces
  come first and a reference record of another kind ends the run early, its edges are the last
  groups of four before its result that read as an edge (two faces, then the two end faces;
  none named by a number no sketch entity has). Two parts' fillets are read so (Rust converter;
  the Python to follow).
- **A record read as a fillet, chamfer or corner relief that KeyWords lists as another type**: its
  class tag drifted; where another record of that type has a class, it is read as that (an edge
  flange read as a fillet, a break corner read as a corner relief) (Rust converter; the Python to
  follow).
- **A rounded outline's sides with their class tag unknown**: the rule that an unknown handle tag,
  the only one left in a sketch with no line read, is a line's now also holds where a curve or two
  of it are read with one end (centrelines from a point named once) and where the ends are
  shared with the arcs read (a rounded rectangle's sides meet only its corner arcs): a base
  flange's outline was read as its four corner arcs (Rust converter; the Python to follow).
- **An edge flange on a tab**: where the reference classes aren't defined in the stream, the
  sheet an edge flange stands on is the flange its references name most; a tab (a later base
  flange on the sheet) is one of them now too, so its edge flanges are read (Rust converter;
  the Python to follow).
- **A part edited in an assembly**: the records that keep its references to the assembly
  (`moExtFeature_c`, `moExtFeatureList_c`, named after the assembly's file) are set aside, as
  `moExtObject_c` is; they make no solid (Rust converter; the Python to follow).
- **A cut KeyWords lists with no dimension goes through all**: its records keep a length
  parameter all the same (10 mm, the default), which was read as a blind depth, so a mitre cut
  across a tube's end reached one wall only. Where KeyWords lists the extrude with no dimension at
  all (`<Extrusion … />`), the cut now goes through all. 44 parts read a cut so; 3 more are
  rebuilt, none less (Rust converter; the Python to follow).
- **A sheet metal body's own settings record (`moPerBodySheetMetalDataNew_c`) is set aside**:
  listed after the flat pattern records as `moSheetMetal_c` is, it makes no solid; it stopped the
  rebuild of 4 parts. 3 more parts are rebuilt (the fourth is a mirrored part with no tree of its
  own) (Rust converter; the Python to follow).
- **A fillet's edges written five references each are read**: some files name each edge by a
  face, the end face at one end, the other face, the end face at the other end and a fifth face
  (where a cut's face is named by three faces meeting, `moFromSktEnt3IntSurfIdRep_c`), one
  `moFaceRef_c` record before each; those fillets had no edges. They are now read as the two
  faces and the two ends. In 4 parts fillets get their edges; none is rebuilt yet (three fillets
  of one part have no radius KeyWords shows) (Rust converter; the Python to follow).
- **A sketch's face plane is also tried turned half round its normal**: where every plane read
  for a sketch puts some of its points outside the part's box and the same planes turned half
  round put them all inside, those are tried too: the face's axes the file gives can run the
  other way from the sketch's (a cut on the side of a tube, drawn from the end the tube starts
  at, landed beside it). They come first where every plane read puts most of the points beside
  the part, else last (a cut's outline may reach past the part on the right one). It applies in
  28 parts; 3 more are rebuilt, none less (Rust converter; the Python to follow).
- **A sketch drawn in an assembly on a plane of another part has its plane**: its plane reference
  names the component (`moContextUnitComponent_c`) where a plane's id would be, and the plane's
  frame follows before the sketch; such a sketch had no plane. 3 parts read it now (Rust
  converter; the Python to follow).
- **Ink markups and extension line indicators are annotations**: `moInkMarkupView_c` and
  `moExtensionLineIndicator_c` stopped the rebuild of 2 parts; they are now set aside as other
  annotations are (Rust converter; the Python to follow).
- **A curve class a sketch brings in, with its tag known, takes no unknown tag too**: where a
  sketch brings in the arc class and then names it by its tag, the one unknown tag left was given
  to the arcs as well, so an arc and the lines at its ends became one curve with three or four
  points ("arc 0 has 3 points"), and the tag, learned as an arc's, spoilt the sketches after it.
  The unknown tag is now left to the steps after (a line's, where it is the only one left). In 10
  parts the sketches are read whole, and 1 more part is rebuilt (Rust converter; the Python to
  follow).
- **A handle tag one of whose curves runs from one end of an ellipse's axis to the other is no
  ellipse's**: an unknown tag every curve of which lies on an ellipse was taken for the ellipse
  class, also where its curves are the ellipse's axes (construction lines); the elliptic cut was
  read as two open pieces. Such a tag is now left to the steps after. 3 more parts are rebuilt
  (Rust converter; the Python to follow).
- **A sketch whose curves the feature stream doesn't hold is read from the configuration's
  stream**: SolidWorks keeps some sketches (the first of a sheet metal part, a perforation's) in
  `Contents/Config-0` and writes an empty sketch, a chain of points at most, in the feature
  stream; such a sketch was read with no curves, so its base flange or cut couldn't be built.
  The first `sgSketch` there not taken yet is now read as the feature stream's sketches are, and
  used where it has curves and dimensions that are all ones KeyWords lists for the sketch (a
  flat pattern's sketch, which KeyWords lists none for, isn't looked for). In 29 parts a sketch is
  read this way, and 2 more parts are rebuilt (Rust converter; the Python to follow).
- **A cut the user named, found by its name alone, is read**: where the record numbering misses
  an extrude, it is found by the name KeyWords lists; one KeyWords gives no type and whose name
  says neither cut nor boss (`Bracket`) was dropped. It is now read as a cut, with a boss
  tried too (nearly every such extrude is a cut through the sheet). In 7 parts 1 to 3 more cuts
  are read; none of them is rebuilt yet, as each stops earlier (Rust converter; the Python to
  follow).
- **Tabs where the class count has drifted are read**: a tab is an object of the base flange's
  class, but KeyWords types it as a tab, not as a base flange, so the count
  wasn't corrected by its type and the tab was read as another class (an edge reference, or
  something absorbed) or not at all. The two types now count as one class; and a named object
  under a tag no class has, whose type is one class's alone, is read as that class's (the count
  is left as it is). In 30 parts 40 more tabs are read, and 4 more parts are rebuilt (Rust converter; the Python to follow).
- **An offset plane parallel to Front keeps its offset**: such a plane stores no rotation, and it
  was read at the origin; its place is now taken from the face data written in its record, so
  sketches on it sit where SolidWorks has them (Rust converter; the Python to follow).
- **A length KeyWords shows as 0 is 0**: it was looked for in the record's bytes like any other,
  and any tiny number there (a denormal) matched it.
- **An open contour flange profile in pieces is built from the joined chain with the most curves**: a sketch
  with a stray line or a centreline read as drawn no longer fails as "closes into a loop" or "not
  one chain" before anything is built (Rust converter; the Python to follow).
- **A fillet set SolidCraft refuses in sheet metal is tried without the edges it refuses.** A
  round on an inside corner of a plate adds material, which SolidCraft can't keep in a sheet
  yet: since SolidCraft 0.53 the whole set fails instead of that edge being left out, and the
  plate's other corners stayed sharp (Rust converter; the Python to follow).
- **A cut's arc whose long way reaches further past the part's box than the shorter one is
  tried last too**, as a boss's was: a pocket closed by an arc on its inside spent the time on
  the long way round (Rust converter; the Python to follow).
- **A cut that takes no volume off but trims the box is no longer set aside as changing
  nothing.** A face cut flush with the outline, a sliver of no thickness, left the box a little
  too big and the part never matched (Rust converter; the Python to follow).
- **A pattern whose copies change the solid most is tried first, and one that changes nothing
  last.** The first way that built was taken, often a row off the side of the part that cut
  nothing, and the time went on the features after it: a sheet metal duct whose window is
  repeated twice each way along it was left with one window of five (Rust converter; the Python
  to follow).
- **The search no longer stops at a fillet that is only too large for the edges tried.**
  SolidCraft's "larger than the faces beside its edges allow" depends on which edges were
  picked, here and for the rounds before; it no longer counts toward giving up on a feature
  SolidCraft can't build. A sheet metal part with four break corners (8, 8, 20 and 20 mm), which
  SolidCraft 0.51 no longer built, rebuilds again, each round on a corner of its own, 0.009 %
  off. Before, the first round took all four corners: with that round alone the part is 0.08 %
  off, inside the 0.1 % the check allows, so the earlier match said little about the others.
- **Sketches whose point ids start one later** (no point 1 at the origin, the origin's point
  numbered 2): a dimension's or relation's point handle h names point h + 2 there, not h + 1.
  Read as h + 1, their point-to-point dimensions measured the wrong points and were left out,
  and the point at the origin wasn't tied to it: changing a parameter moved the sketch off the
  origin. The shift is taken where the point-to-point dimensions then measure what they say and
  don't as read; the origin is the point handle 0 names, where it lies at the origin. 41 of
  1408 sketches in the parts read whole.
- **Sheet metal recognition no longer changes the part.** SolidCraft remakes the body at the
  rule's thickness, so a rule of the wrong thickness gave a thinner or thicker part without a
  word. Recognition is now kept only where it changes the volume by at most 1 % (bends remade
  come to a few tenths of a percent). Where the part's template and its sheet metal body state
  different thicknesses, both are tried, in the rebuild (at the base flange) and in the
  recognition (the one closest to the solid is kept): parts disagree on which of the two the
  body has.
- A face record whose axes are written as the matrix's columns (its x not in the face; seen on
  sketches on a sheet metal flange at a slant) is read the other way round; sketches on sheet
  metal faces are also tried turned half round and seen from the other side.
- Fillet edges on sheet metal: SolidCraft's flange face names (`F3:end1:l1`, `F3:bend.outer:l3`,
  `F11:far`, `F7:top:F6:side:l1`, a plate's numbered `F3:face:2`) are read; a flange end a cut
  replaced (`F3:end0:l1#[F8:side:a1]`) is that cut's side face; a flange's ends are one face for
  all its panels, as SolidWorks names them.
- Hole Wizard holes named by their diameter (`Ø12.5 (12.5) Diameter Hole1`, in German
  `... Durchmesser Bohrung1`) and the German parameter names `Bohrerdurchmesser` and
  `Bohrungstiefe`; a slot (`Langloch`, `Slot`) stays TBD.
- **A pattern's features kept their ids from before the rebuilt features were numbered after
  the part's own**: the final design repeated other features (or none) and was refused ("the
  rebuilt design didn't match"). Every part with a pattern was affected.
- A plate whose loops SolidCraft closes otherwise is also tried with all its sketch's profiles;
  a bend radius of 0 is written as 0.001 mm (SolidCraft needs one over 0), a missing K-factor as
  0.5 (it changes only the flat pattern).
- Fillet candidates leave out the edge between a plate's two numbered faces (a hole's halves,
  which meet smoothly: "there is nothing to round").
- `kw_feature_own`: a KeyWords element closed at once has no dimensions (`kw_feature` reads on
  into the next element's); used for the sheet metal features.

#### Changed
- **The command-line converter's search is much faster (Rust converter):** it keeps one SolidCraft
  running with the design open and swaps only the features that changed, instead of having the
  whole tree built for every design it tries (about 0.3 s instead of 2 to 4 s on a long tree; a
  sheet metal part took 271 s, now 40 s). Where SolidCraft doesn't take a design that way, it is
  opened whole as before. The plugin's search is unchanged: its host runs only reading commands.

## [0.19.1] - 2026-12-18

### Fixed
- The plugin's reader decodes `moBoss_c` as a boss, matching the Python reader.
- Write equal opposing boss depths as a symmetric total span and unequal blind depths as two distances (issues #6 and #12). Preserve separate construction axes when resolving repeated line handles, constrain origin distances to the fixed origin, and prevent sketch IDs from being mistaken for reference planes in Python. Correct the Python relation tolerance to 0.05 mm.
- Resolve grouped horizontal and vertical lines independently in Rust and use the sketch's unresolved operands to rank curve-numbering shifts, matching the Python writer.
- Preserve the implicit sketch origin when recovered construction lines reference it, preventing a missing-point panic.
- Keep importer loss reports within SolidCraft's text and item limits, retaining full report entries in the report details when needed.

### Added
- A part rebuilt from its feature tree keeps its body and face colours when it is rebuilt as one body. Python and Rust.


## [0.19.0] - 2026-12-12

### Investigated
- Follow-up to the reported missing-feature issue. Sketch-relation and dimension handle
  resolution was audited against the samples' own stored dimension values: the canonical
  entity-numbering space the writer resolves through is confirmed (99.5% agreement across
  the deciding cases; an alternate numbering the file also contains is documented as a
  decoy), the decode gaps found on the way are fixed below, and the residual rebuild
  mismatches are characterised as geometric rather than decode-level (see ISSUES.md).


### Added
- A sweep cut whose path lies in the profile's plane — which SolidCraft's sweep refuses, and a
  sharp mitre fails its boolean — is built by sweeping a synthetic profile square to the path at
  its start, so the native sweep computes the mitre exactly (B-033; Python and Rust). This decodes
  the sweep from the record; it does not read the saved solid.
- The vault window works on macOS and Linux (F-048): folder dialogs (`osascript`; `zenity` or
  `kdialog`), Show in Finder or the file manager, finding and opening SolidCraft, and example paths
  and wording that fit the system. Tested with stand-in system commands; see the working log.
- `tools/convert_sample.py --cycle` runs shuffled chunks that cover a whole model set before
  reshuffling; `--cycles` bounds a run and `--include` pins selected regressions. A persistent
  baseline does not learn new losses. `--exe` selects a copied converter without locking the build
  output. The native converter can write the final design, and each result counts expected versus
  delivered sketch dimensions without including private names in
  the aggregate console summary.
- `tools/feature_blockers.py --dimensions-only` separately censuses saved-but-unread dimensions,
  dimensions rejected by the writer and losses during shared-sketch contour selection, using the
  existing per-part timeout and memory limits. `--sample N --seed S` gives a fast, reproducible
  reader/writer check without running the geometric search.
- Construction lines and centrelines in pre-2015 sketches (F-039). A segment record's
  start/end references are positions in the point-record list in these files, not `point id - 1`
  as in 2015+ files; the reader now remaps by position and matches records to lines by their end
  points. 2015+ files are unchanged. Python and Rust stay in parity, with zero feature and design
  differences on the pre-2015 samples.

### Fixed
- Honesty revert: the decode path no longer sources feature geometry from the part's saved solid.
  Surface cuts, boundary surfaces, body deletes, ribs, drafts, move-faces and 3D-placed holes were
  being reconstructed from the saved solid (the answer) rather than decoded from the feature
  records — which inflated the conversion/rebuild counts and would silently produce wrong geometry
  on files where the face-tagging differs. That sourcing is removed (Python and Rust); those
  features are TBD with honest reasons until decoded from the records, and the solid is used only
  for import bodies and rebuild validation. Honest re-measurement: 27 of 198 sample parts rebuild
  (was reported as 29) and 20 of 22 sample holes convert (was 22); dimension censuses essentially
  unchanged. The reconstruction code is kept, unused, for the genuine record-based decode
  (working-log 277).
- Construction arcs and circles no longer bound an extrude's profile. The loop finder already
  skipped construction lines but included construction arcs and circles, so a sketch whose
  dimension references had materialized construction copies of its arcs (a boundary surface's
  sector, a repeated contour) produced degenerate two-arc loops and the extrude fell back to a
  wrong region. Python and Rust (working-log 270).
- Two distinct lines with an exact directed `sgAnglDim` value now produce an angle constraint and
  a degree-valued model parameter. Duplicate, unresolved or mismatched line references remain rejected
  (B-028).
- Dimension handles whose class tag's high byte exceeds `0x80` are no longer discarded. The raw
  handle reader now accepts the full high-bit tag range in Python and Rust, restoring previously
  dropped circle, line and point references (B-028).
- Named `edgeRadiusObject_c` records become fillets only when the file's own feature list confirms
  that type, sharing the existing radius and edge-reference reader rather than guessing from shape.
  Checked against three independent private layouts. Their rebuild-search timeouts remain F-006;
  no exact-match gain is claimed (B-029).
- Repeated sketches can now use different contours for different bosses/cuts. Saved circular edges
  resolve ambiguous centres and arc senses, `FACE_ID_2001` identifies each feature's contours, and
  shared-sketch clones are filtered and ordered independently (B-026). Python and Rust.
- A metric-matching rebuild now needs geometric proof, not just volume/area/box agreement. Native
  conversion checks candidate-minus-reference and reference-minus-candidate volumes. If a boolean
  is unavailable, exact face surface/area/centre evidence is required; it never overrides a measured
  mismatch. SolidCraft's read-only host always uses that face check, and its timed evaluator now
  forwards the host-specific policy. Identical/shifted-solid tests and real-host verification (B-027).
- Shared-sketch dimensions survive contour selection: the current repeated parameter is read,
  handles stop at the next parameter, validated radius/diameter records are recovered, references
  are renumbered, required reference lines stay construction geometry, and unrelated points are
  removed. Point/point and point/line dimensions are written only when their geometry agrees with
  the saved value, without substituting horizontal, vertical and Euclidean meanings for one another.
  Point references use ordered ID+1, direct-ID and record-position readings only when each has a
  unique geometric match, rather than mixing interpretations and rejecting the dimension. Arc-only
  unresolved references, other line-to-line layouts and offsets remain tracked in B-028. Two distinct
  parallel lines with an exactly matching saved separation now become parallel and point-line-distance
  constraints; single-line, non-parallel and mismatched cases remain rejected.
- Dimension recovery now preserves original point-record order through contour filtering and merges
  points already decoded by the general entity reader when external classes move their coordinates
  beyond the legacy scanner window. Repeated parameter objects inherit classes only with compatible
  raw handles. Operands stop after the first contiguous handle sequence. Classless parameters are
  accepted only from decoded operands and exact measures, including point, point-to-line and
  parallel-line dimensions. Arc-centre distances and unique saved line lengths are supported;
  ambiguous alternatives remain rejected (B-028, B-037, B-031).
- Saved sketch relations retain their primary `ID+1` reading whenever it validates. Direct and
  positional fallbacks are written only when exactly one reading satisfies the relation's geometric
  checks. Accepted relations rose from 519 to 824 in the matched 40-model census, with no model-level
  losses (B-032).
- A sketch with no decoded plane returns a named pending result instead of raising an exception or
  inventing a plane, in both Python and Rust.
- Verification: matched private dimension coverage is 330/413, 591/711, 591/725 and 483/833 across
  four samples. Five of five previously successful native models still rebuild with 23/23 dimensions
  against SolidCraft CLI 0.51.2. Accepted sketch relations reach 859 with no model-level losses.
  Latest full-suite runs: 171 Python tests (5 skipped) and 63 Rust tests pass. No private names,
  paths, geometry or per-file results are included.

## [0.18.0] - 2026-11-27

This release expands editable feature-tree conversion and fixes a serious rebuild-memory failure.
Rust previously allocated every sketch-plane combination before trying one: 293,932,800,000
combinations in one public NIST case, driving a conversion to **43 GB**. The search now iterates
lazily, and the process watchdog terminates a conversion and its process tree when its memory cap is
exceeded. The complete 356-part public batch finished with **zero memory-limit terminations**.

### Release verification

- **21 of 22 regression parts rebuild, with zero losses.** PartT8 is restored by using only the
  file-selected fillet edges; the timeout and 0.1% match threshold are unchanged.
- Full public structural batch: **29 of 356 exact feature-tree rebuilds (8.1%)**, up from 26.
  All 12 previous crashes are cleared; no previous match is lost.
- NIST: **0 of 19 exact matches**, 12 fully decoded rebuild attempts and 7 reader-blocked parts.
  This is unchanged in success rate; imported-solid fallbacks are not counted.
- Private release sample: **6 of 40 exact rebuilds**, no losses, crashes or memory-limit events.
  Only this aggregate is public; names, paths, geometry and per-file results remain local.
- **120 Python tests pass (5 skipped); all 19 Rust tests pass.** Python/Rust parity is zero
  differences on 54 public files and 43 designs. Checks used SolidCraft CLI 0.50.0.
- See `logs/survey-0.18.0.md` for the measured release summary. The remaining long private scan is
  diagnostic work and is not needed to validate this release.

### Added
- `tools/process_limit.py` adds a watchdog that checks working-set memory and terminates a
  conversion and its process tree if `--memory-mb` is exceeded (default 8192 MiB). Timeout and
  memory-limit results include the reason; large output is drained without deadlocking the watcher.
- `tools/convert_sample.py` accepts a whole folder as well as a list, skips lock files, and takes
  `--timeout` for long per-part conversion runs. JSONL results are flushed after every part and
  aggregate progress prints every ten parts. Files over 250 MB run singly by default to limit
  memory pressure; ordinary files keep the selected `--jobs` count.
- The unattended check queue can run a rotating private external sample alongside the existing
  long sample, with a commit-derived seed, eight jobs and a separate regression baseline. Private
  filenames and paths stay in the private check directory; only aggregate outcomes go in public logs.
- `tools/feature_check.py` and `tools/rebuild_triage.py` rebuild parts in parallel with `--jobs`
  (default 20), preserving report order and per-part errors. Process-based regression tests cover
  the new runners. Triage's default per-part budget is now 300 seconds (was 90), with a CLI
  regression test for the default. `tools/feature_blockers.py` reads parts with `--jobs` (default 20), with per-part
  timeouts, memory caps and optional incremental JSONL output, so one difficult file cannot hold up
  or erase the rest of a full-folder census.
- Body and face colours from Parasolid `SDL/TYSA_COLOUR` / `SDL/TYSA_COLOUR_2` attributes are
  written as AP214 presentation styles in STEP, with identical RGB styles shared. Python and Rust.
- Body moves (`moMoveCopyBody_c`) convert to SolidCraft's move: translation and rotation are
  written as a rigid matrix, with the original translation-only form kept for identity rotations.
  Python and Rust. Independent body copies remain to be done.
- Ribs (`moRib_c`) convert to SolidCraft's rib: the wall's sides, thickness and free-edge profile
  are read from the rib's own faces in the part's solid (ported from cadkit-kernel
  `ck-swedit/src/rib.rs`, MIT; see THIRD_PARTY_NOTICES.md); its side and whether its ends run on
  to the body are chosen in the rebuild. Python and Rust.

### Fixed
- Fillets use only the edge set selected in the SolidWorks file (`tangent_chain: false`), rather than
  adding SolidCraft's tangent-propagated edges. PartT8 matches again through Python and Rust within
  the normal 300-second budget, restoring the 21-of-22 regression baseline (B-023). The match
  threshold and search timeout are unchanged.
- Straight, uniformly spaced `moCurvePattern_c` features now convert as linear patterns when the
  record uniquely references an unused one-line path sketch. The line and sketch plane supply the
  direction; count and spacing are required. Two public parts become fully decoded; unspaced and
  genuinely curved cases remain TBD. Python and Rust.
- Mid-plane extrudes (`moEndSpec_c` type 6) are read from the file and written as symmetric
  total-distance extrudes, with only the symmetric direction offered to the rebuild search.
  Other end conditions keep their previous behavior. Python and Rust; layout checked against
  public samples with help from cadkit-kernel.
- Linear patterns whose KeyWords contain one consecutive `FIX_n` spacing/count pair now read those
  values instead of becoming TBD. Two public parts, with five such patterns each, are now fully
  decoded. Ordinary `D1`/`D3` dimensions remain unchanged. Python and Rust.
- Through-all bosses no longer index a nonexistent previous feature when an imported body precedes
  them; the search checks `i > 0` before using it. All 12 GrabCAD crashes now return normal results,
  and three are exact rebuilds. The full 356-part result rises from 26 to **29 exact matches (8.1%)**,
  with no previous match lost.
- The Rust rebuild search no longer allocates every sketch-plane combination before starting:
  combinations are iterated lazily, like Python's `itertools.product`. One NIST part had
  293,932,800,000 combinations and previously exhausted memory in seconds.
- The main rebuild search budget is now 300 seconds in Python and Rust (was 240), matching the
  triage default. One previously timed-out regression part matches again.
- Revolves and revolved cuts are included at their own place in the sequential rebuild, and the
  material bounds account for later revolves. Previously the design writer emitted them but the
  rebuild skipped them. Python and Rust, with rebuild tests; older unread centrelines remain F-039.
- SolidWorks 2012 saves whose standard planes are kept in `Contents/Config-0` (the five NIST CTC
  2012 parts) now have their feature trees read: the stream's start number is the one that lets
  the most records be told apart. Feature names are read where the node tag's class number is past
  255 (0x81..), which brings in features the numbering found but didn't name (FTC 06/08/09 2015
  saves gain patterns, revolves, fillets; FTC 08 2015 now has no unconverted feature). Python and Rust.
- Sketches whose curve handles carry tags the stream's numbering doesn't give (the numbering
  drifted before the first sketch, and no sketch brings the handle classes in to learn them from)
  now read their lines and arcs: NIST FTC 06 (2018 and 2015 saves), FTC 08 and FTC 09 (2015).
  FTC 06's Boss-Extrude1 and Revolve1 convert. Python and Rust.
- Draft and Move Face (offset) convert: the angle or distance from the file, the faces (and a
  draft's neutral plane and pull) found from where they end up in the part's own solid; written
  as SolidCraft `draft` and `offset_face`, in Python and the Rust port.
- A cut that keeps its profile and takes the rest (SolidWorks' flip side to cut) is tried in the
  rebuild search, emulated as a cut of a large square with the sketch's loops as its holes.
### Fixed
- Hole Wizard holes whose placement sketch the record numbering missed now convert: KeyWords'
  placement sketches (`Type="Sketch"`, no `Dissectable`) are recovered, a 3D placement sketch's
  points are read from its own point records, and a hole's sizes are read past its 3D sketch
  (NIST FTC 06, 07, 09, 10).
- Features whose class tag has lost its high bit (the numbering ran past it: FTC 09 and FTC 08's
  2015 saves, the FrameBracket sample) are recovered by name instead of dropped; their first
  extrudes were missing from the tree.
- Fillet and chamfer edges whose own faces aren't numbered 1…N in order are read from the group
  each edge is written in (header `04 00 00 00 00 02 00 00`): FTC 09's chamfers (both saves),
  FTC 08's Fillet4/5, and 29 fillets and chamfers across the NIST and GrabCAD parts.
- A hole's placement sketch gets plane candidates from the hole's own cylinders in the part's
  solid (ported from cadkit-kernel's `hole.rs`, MIT OR Apache-2.0; see THIRD_PARTY_NOTICES.md):
  holes on a model face (FTC 09) no longer have only a standard plane to try.
- Parameter names that would start with a digit (Hole Wizard names such as `15/64 (0.23438)
  Diameter Hole1`) start with `_`: SolidCraft read the leading digits as a number and the hole
  failed with "unknown parameter".
- Chamfers of round edges (a hole's rim): their own cone faces in the part's solid say which
  edge (the one at the cone's radius, nearest the cone along its axis; hole bores, seams left
  out). The search tries a pattern's directions in order of how much they change the solid, so a
  direction that puts copies off the part comes last.
- Parameter values saved by SolidWorks 2012 (2 zero bytes after `FF FF FF FF`, not 4 and an
  empty text field): the five NIST CTC 2012 saves' Hole Wizard holes, fillets and chamfers convert.
- Fillet and chamfer edge groups whose four face references have wider, varying spacing now read
  sequentially, skipping header-shaped bytes inside a reference. NIST CTC 02's Fillet3 (both saves)
  and FTC 06's Fillet2 (2015 and 2018) convert. Python and Rust.
- Linear and circular patterns found by name (KeyWords `LPattern`, `CirPattern`) are recovered
  (FTC 06, 08 and 09's 2015 saves).
### Fixed
- Sketches in files saved before about 2010 are read: their point records are marked `FF FF 07 00`
  where later files write `FF FF 1F 00`. Of 149 parts blocked on sketch reading, 15 no longer have
  a sketch whose curves weren't read (71 to 56); 2 of them now rebuild to match their solid.
- An arc handle tag whose two-point curves all fail to find a centre is read again as the line
  class (the class numbering drifted by one; a hex bolt's edges): kept where fewer curves are left
  unread. Python and Rust.
- Where reading a sketch's curves from its points' handles leaves some unread, its curve records
  are read instead (with help from cadkit-kernel): each names its ends, and an arc or circle its
  centre, by position in the point list. In the 149-part set: unread-sketch parts 56 to 47, parts
  with an arc of no centre 38 to 22, none worse; the A2773 bolt now rebuilds to match.
- Split features (`moSplit_c`) go into the feature tree as SolidCraft's Split Body: the plane
  the record names (or a straight line of the sketch before it), keeping both pieces, the first
  or the second, chosen in the rebuild search (Python and Rust port).

### Changed
- STEP output is smaller (issue #1): point coordinates, knots and weights are written to 12
  significant digits (1e-9 mm on a metre-sized part) instead of 17; a curve or surface whose knots
  would become equal keeps them in full. The largest GrabCAD sample: 39.5 MB to 33.8 MB (-14%).
  Python and Rust writers both.

### Added
- Sketch planes: face plane references with a flag byte and no FF block are read, and shared
  sketches (`SketchN<k>`) take their base sketch's geometry and plane (55 of 93 plane-blocked
  parts now have every plane, was 8). Python and Rust.
- `tools/publish.py`: `check` finds personal data (home and cloud-folder paths, e-mail addresses,
  and the private names and words kept in a private folder outside the repository); `export`
  writes the repository into a clone of the public one with private names replaced by fixed
  aliases, then checks it. Nothing is committed or pushed by it.
- `tools/checks.py`: a check queue that follows a branch and runs the whole suite on each new
  commit in a checkout of its own (build, parity, tests, regression set, and the long sample run
  while idle), with a report per commit; `tools/rebuild_set.py` and `tools/convert_sample.py`
  run the regression set and the sample.
- `ROADMAP.md` and `CONTRIBUTING.md`: where help is most useful, which recent fixes need checking
  on more files, and the rules for contributing.
- The public repository's CI build and release workflow, version stamping and LICENSE.
- **Scale** (`moScale_c`) comes across as SolidCraft's scale: its x, y and z factors from the
  record (KeyWords lists no dimension for it), the point it scales about (the origin, the solid's
  centre of mass or the middle of its box) chosen by the rebuild check. Before a scale, the
  search's volume bounds and box check are off: the solid is still to change size.

### Fixed
- Lengths from KeyWords (thin extrudes, shells, domes, pattern spacings, threads) are in the
  document's units and rounded for display: they are now taken exact from the feature's record,
  so inch parts no longer come out 25.4 times too small.
- An extrude whose depth is only in KeyWords is built to that depth, not tried as through all.
- A sketch whose plane reference is written after it is tried on that plane too.
- The rebuild search no longer retries every combination of later sketches' planes when an early
  sketch's plane is wrong: plane sets that repeat a prefix that already failed are skipped.
- An extrude whose sketch isn't found is TBD (the plugin stopped on it).
- A partial build smaller than the part, with nothing left that adds material, is dropped: a
  boss read as a cut no longer passes because it changed the solid.
- An extrude whose sketch plane reads through the origin is also tried starting at a face of the
  body so far (SolidCraft's `start_offset`): sketches on faces whose plane isn't stored, or on a
  pocket's floor.
- An arc whose centre was read at the wrong point is given the sketch point that makes the lines
  meeting it tangent.
- A thin cut kept under the plain cut class gets its wall from KeyWords' `D5`.
- An extrude or revolve whose sketch has no curves read is TBD instead of building nothing.
- A boss whose sketch has a loop reaching past the part (a stray circle read with the outline) is
  also tried without it.
- Hole Wizard holes: a tapped hole's `Thread Major Dia.` where it has no drill diameter, and the
  `Diameter`, `Depth`, `C-Bore Diameter`, `C-Bore Depth` names some files use.
- A Hole Wizard hole whose record names no size takes it from its default name (`M3 Clearance
  Hole1`, `M3 Tapped Hole1`, `Tap Drill for M2 Tap1`) with the ISO 273 and ISO 261 tables.
- A Hole Wizard hole placed by a 3D sketch: its points are read and drilled on the plane through them.
- Every part is rebuilt in sequence: plain extrude-and-cut parts now also get a boss read as a cut,
  starts from a face and stray loops left out.
- A circle whose radius matches none of its sketch's circle dimensions is centred on the point at
  a dimensioned radius from its through-point.
- A fillet whose edge the file gives as one face twice (a cylinder's rim) is matched to that face's edges.
- An extrude whose sketch has no curves of its own (edges of the model it selects) is tried as an extrude of each
  flat face of the body so far, its sketch a projection of that face.
- Datum targets and coordinate systems are kept in the tree, making no solid.
- Fillet edges are found from the part's own face tags (with help from cadkit-kernel): the edge each
  fillet face of the saved solid rounds, whatever the sketch's curve numbering.
- Rolling-ball fillets whose ball fills both supports (a pipe bent round a corner) are built as the tube round
  their spine, and full rounds between parallel faces as half circles, instead of a fitted approximation.
- STEP knots a rounding error apart are merged.

### Changed
- Features kept in the tree that make no solid (unused sketches, reference axes, cosmetic
  threads, combines) are `kept` in the tree summary, and the plugin's import report lists them
  as information instead of among the features not converted.
- Sketch text says why it isn't converted: SolidWorks keeps the words, their size and place, not
  the letters' outlines, so SolidCraft's own lettering can't be matched to the solid exactly.

## [0.17.3] - 2026-11-23

A sketch's chain record is read, and a rebuild that doesn't match now says what shape its cause
has.

### Added
- **A sketch's chain record is read and kept.** `moSketchChain_c` — 196 parts write one, at the end
  of the sketch — is a `u16` count and then that many `u32` point ids: the points a chain runs
  through, in order, in the sketch's own numbering (Bucket's 12 are its 12 lines' points,
  spring_holder_v1's 10, PartT_7's 18, 19, 20, 17). Kept on `Sketch.chain`. It is a different
  numbering from the region's curves, which is why the two records looked unrelated. It does not
  settle F-047, and the lead is now spent: the points Bucket's and PartT_7's chains name but the
  reader lacks (3, 18), and Rocker Arm's missing arc ends (9, 11), have no record of their own
  anywhere in the sketch, so the file stores no position for them to be read from.

- **A rebuild that doesn't match is signed by the shape of its cause.** `verify.mismatch_signature`
  reads the numbers a candidate came out with and names the first thing to look at: too much
  material points at a loop taken as an island or a cut that didn't take, too little at a missing
  feature or a wrong direction, the same volume with a different area at a missing or wrong fillet
  or chamfer, and a box that moved on its own at the placement. A design that doesn't build is
  signed by what stopped it. `feature_check` writes it in the report's notes (`too much material
  (+12.2%): a loop is an island, or a cut didn't take`), and the closest attempt is kept
  (`verify.LAST`) so the numbers signed are the best the search reached, not its last try.

### Fixed
- **Opening a large pre-2015 file could take minutes.** Finding where its numbering starts
  numbered the whole feature stream for each of up to 600 starts; only the stream up to where
  `moRefPlane_c` is brought in decides it, so only that is numbered now (the same start on all
  33 old samples, which now read in 3.3 s together).
- **The rebuild search spun on parts built in sequence.** It stepped through every set of extrude
  directions (3 ** extrudes, billions for 20 extrudes) only to skip each, until the 240 s budget
  ran out; one set is taken now, as the directions are chosen feature by feature anyway.
- **The tests took hours and four failed.** The vault tests imported whole trees with the rebuild
  search on every part; they now import without it (the rebuild has its own tests), so they are
  quick and the same every run. `test_archive` failed to load under `discover`. All 80 tests
  pass in 94 s.

### Added (plugin)
- **`plugin/`: a SolidCraft importer plugin** (Rust, WebAssembly) that opens `.sldprt` files with
  their feature tree, checked against the part's own solid through SolidCraft's `evaluate`
  interface. A port of this converter: the same reading on all 199 sample parts, the same
  designs, the same rebuilds on the 22 compared. `plugin/build.ps1` builds `plugin/sw2sc.zip`.

### Results
- **Full feature check over `samples/slippad-solidworks` (35 parts) on 0.47.0:
  10 rebuilt and matching, 19 rebuilt without a match, 4 not fully decoded, 2 pre-2015**
  (`logs/survey-0.17.3.md`, `logs/feature-check-0.17.3.md`). Every part has the same result as
  0.17.2, part for part — what this release should do, since the chain is kept as data and
  nothing in the rebuild path reads it.
- The signatures are what the report gains: 8 of the 19 mismatches name the shape of their cause,
  the other 11 `no build to compare` (the search spent its budget before evaluating a candidate).
- F-047 is no further forward: its chain lead is spent (see the issue).

## [0.17.2] - 2026-11-23

A rebuild check now says which SolidCraft checked it, and refuses to be believed otherwise.

### Added
- **The kernel a rebuild used is recorded, and checked.** SolidCraft is built most days, and a
  check tool silently took whichever `solidcraft-cli` it found first — the installed 0.44.1
  while the checkout stood at 0.47.0. `verify.kernel_status` compares the CLI with the checkout
  beside it (its version, and the binary's build time against the checkout's last commit) and
  gives the reason when it is behind. `feature_check` and `rebuild_triage` write that line into
  their reports and warn on stderr; a conversion records it in the design's metadata
  (`rebuild_check`) and warns (B-022).

- **Sketch regions are read and kept.** A sketch's `moSketchRegion_c` names the curves of the
  region SolidWorks made, each with its tag resolved through the file's own class table
  (`Sketch.region`). Kept as data: the tag is `sgArcHandle` for circles too, so it does not by
  itself tell an arc read from one point from a circle (F-047, still open).

- **A tie between two 0.47.0 CLIs is no longer the installed copy's.** The app updates itself,
  so `find_cli` could take `C:\Program Files\SolidCraft` while the report named the checkout
  build. A build from a checkout now outranks an installed copy at the same version, an
  installed copy is reported stale, and `feature_check` passes the CLI it reports into the
  rebuild. It also prints each part as it goes instead of only at the end.

### Results
- **Full feature check over `samples/slippad-solidworks` (35 parts) on 0.47.0:
  10 rebuilt and matching, 19 rebuilt without a match, 4 not fully decoded, 2 pre-2015**
  (`logs/survey-0.17.2.md`, `logs/feature-check-0.17.2.md`). Against the 0.17.0 report, 11 parts
  that stopped on an unread feature now decode, and 4 more rebuild and match; none regressed.
- Refreshed to today's `main` (0.47.0, commit 1f8df8628) and rebuilt `solidcraft-cli`. Boom still
  rebuilds from its tree and matches its solid exactly; PartT8, bearing_3x6x2 and
  Top_modular_aperture_v2 still match. The idler arms' R1 outline fillet is still refused, now
  with the wall measured at 0.906 mm: their arc is right, and what SolidWorks rounds over the
  hole's face the kernel will not yet do.

## [0.17.1] - 2026-11-23

A hole at a rounded end came across as a lump.

### Fixed
- A sketch's loops are nested by each arc's real curve, not by its chord. A hole inside an arc
  that bulges outward (Boom's fourth pin hole, in a 2.275 mm round end) fell outside its
  outline and was extruded as an island: a solid lump where SolidWorks has a hole (B-021).

### Results
- Boom (CAT wheel loader) now rebuilds from its feature tree and matches its solid exactly:
  sketch, an extrude, a 4-edge fillet, a through-all cut and a pin — 4413.955 mm3, 4491.51 mm2.

## [0.17.0] - 2026-11-19

Chamfers and Hole Wizard holes come across, and features the file's numbering hid are found.

### Added
- **Chamfers** become SolidCraft chamfers on the edges SolidWorks chamfered: distance (`D1`) and
  angle or second distance, tried on both sides where the two differ.
- **Hole Wizard holes** become SolidCraft holes (SolidCraft has the feature: simple, drilled,
  counterbore, countersink), drilled at the hole's placement-sketch points, with SolidWorks'
  sizes ("Hole Dia.", "C'Sink Dia.", "C'Sink Angle" …) as model parameters. Blind or through
  all, and the side, are settled by the rebuild check.
- **Features KeyWords lists as extrudes, holes and cuts** (`<Extrusion>`, `<HoleWizard>`,
  `<Cut>`) are recovered by name when the record numbering misses them; an extrude KeyWords
  types as a boss or a cut is read as that. `moCut_c` reads as a cut-extrude.
- Parts with fillets, chamfers or holes are rebuilt feature by feature: each extrude only the
  ways that change the solid and keep it inside the part's own box, so parts with many
  extrudes no longer run out of tries.

### Fixed
- Six files crashed the reader after 0.16.0's recovery (a recovered feature had no record).
- SolidCraft names an extrude's far face `bottom` too; edges on it weren't found.
- Circles whose handle class the numbering doesn't know (one point per curve) are read.
- A hole's sketch follows the feature-id remap when the rebuild joins the converted part.

### Results
- 16 parts rebuild from their feature tree and match their solid (14 in 0.16.0), among them
  Top_beltSupportRim (a 70-degree chamfer) and Top_modular_aperture (Hole Wizard countersinks).

## [0.16.0] - 2026-11-19

Fillets come across as SolidCraft fillets, on the edges SolidWorks rounded.

### Added
- **Fillets** are read from the file: the radius (a model parameter, `Fillet1_D1`) and the
  edges, which SolidWorks names by the faces meeting there (a face swept by a sketch curve of a
  feature, an end face, an earlier fillet's face). sw2sc rebuilds the part up to the fillet in
  SolidCraft, lists its edges by SolidCraft's own names (`F5:side:l3|F5:top`) and works out
  which edges are SolidWorks': which sketch curve each SolidWorks entity number is, which end
  face is the start, consistently across all the part's fillets. The fillet is written with
  those edges and names, and the part is kept only if it still matches its own solid.
- **Features the record numbering missed** (88 fillets in the samples, and chamfers and others)
  are now found by their name from KeyWords' feature list, so they keep their place in the tree
  instead of disappearing; a missed fillet is read as any other.
- Sketch text marks its sketch TBD (it isn't converted yet).
- A part whose own solid imports as open faces (no volume) is checked by its area and box.

### Results
- 14 distinct parts rebuild from their feature tree and match their solid (13 in 0.15.1, now PartT8 too); none lost.
- PartT8 (griper robot) is the first part with fillets rebuilt from its tree: sketch, extrude,
  a 60-edge and a 12-edge fillet, matching its solid.
- The idler arms' outline fillet (R1 all round) is refused by SolidCraft ("not supported yet:
  the fillet is larger than the faces beside its edges allow"), so they keep their solid.

## [0.15.1] - 2026-11-19

### Changed
- **Offsets are SolidCraft offsets.** A SolidWorks Offset Entities now becomes SolidCraft's own
  associative offset (Sketch > Offset), driven by one offset dimension with the SolidWorks
  parameter (`Sketch2_D4`), instead of a parallel and a distance per line. solidcraft-cli makes
  the offset from the loop it follows; it's kept when its curves are the ones SolidWorks drew
  and the part still matches its solid, else the 0.15.0 constraints stay. Extrudes that used the
  loop use the offset's curves.

### Results
- Part K: one offset dimension holds the outer loop; the sketch is at 0 degrees
  of freedom, and D4, D3 and D2 each rebuild the part as SolidWorks would.

## [0.15.0] - 2026-11-19

Sketches stay where SolidWorks put them: construction lines, the origin and offsets come across.

### Added
- **Construction lines** are read from the sketch's segment records (where their numbering
  checks out against the curves already read) and written as SolidCraft construction lines,
  kept out of profiles. A centre rectangle keeps its diagonals, so the relations putting the
  origin on them now hold the sketch on the origin.
- **Offsets** (Sketch > Offset Entities, the `D4` of Part K): SolidCraft has no
  offset constraint, so each offset line is written parallel to its partner at a distance
  driven by the offset's parameter (`Sketch2_D4`), and each offset arc concentric with its
  partner and tangent to the lines it meets. Changing `Sketch2_D4` moves the whole loop.
- Revolves try construction lines (centrelines) first as their axis.

### Results
- Part K's sketch is fully constrained (0 degrees of freedom), centred on the
  origin, with the outer loop 3 mm off the inner one all the way round.
- The 13 parts that rebuild still match their solid; 121 constraints in all (was 93).

## [0.14.0] - 2026-11-19

Sketch dimensions and relations come across with the feature tree.

### Added
- **Sketch dimensions** become SolidCraft driving dimensions, each with a model parameter named
  after the SolidWorks one (`D1@Sketch2` is `Sketch2_D1`): distances between points, radii and
  diameters. Only dimensions SolidWorks lists for the sketch are used, and only where the stored
  value matches what it measures.
- **Sketch relations** become SolidCraft constraints: horizontal, vertical, tangent, parallel,
  perpendicular, coincident, point on a curve, midpoint, the corner where two lines meet,
  equal, collinear, concentric, symmetric, points level or plumb. A relation is written only
  when everything it names was read and it holds in the sketch; relations to projected model
  geometry (the origin, an axis, a model edge) are left out for now.
- **Extrude depths** are model parameters too (`Boss_Extrude1_D1`), so changing one in
  SolidCraft rebuilds the part.
- If a sketch's constraints ever made the rebuild differ from the solid, the part keeps its
  features without them instead of falling back to the imported solid.
- Revolves are read and tried (they don't rebuild to a match yet, so those parts keep their
  solid). The rebuild check uses the newest `solidcraft-cli` it finds, by its `--version`.

### Results
- The 13 sample parts that rebuild from their feature tree still match their solid, now with
  93 constraints and their sketch dimensions. Part K: 27 constraints and the
  dimensions D1 = 50, D2 = 150, D3 = R3 plus the 20 mm depth.

## [0.13.0] - 2026-11-19

Parts come across with their own feature tree where it is decoded.

### Added
- **Feature trees (F-006, in progress).** sw2sc reads a part's features from its own feature
  stream: sketches (points, lines, arcs, circles and the plane or face they are on), extrudes
  and cut-extrudes (depth, direction), added planes, and imported bodies. When every feature of
  a part is decoded and SolidCraft's `solidcraft-cli` is on the PC, the part is rebuilt from
  those features and kept only if its volume, surface area and size match the solid SolidWorks
  saved; the part then opens in SolidCraft as editable sketches and extrudes. Otherwise it keeps
  its exact imported solid, as before.
- Every part's design records its feature tree in the sw2sc metadata: each feature's name,
  kind, and whether it converted or is **TBD** (with the SolidWorks class it would need), in its
  place in the tree.
- Files from before 2015 and from 2015 on, in any language (feature names are not used).
- Tools for the work: `tools/feature_check.py` (rebuild and compare every part in some
  folders), `feature_stats.py`, `feature_blockers.py`, `feature_debug.py`, `feature_survey.py`,
  `archive_check.py`. How the format was worked out, wrong turns included, is in
  `logs/working-log.md`.

### Results
- Over the three sample sets (199 parts): 13 parts rebuild from their feature tree and match
  their solid; 71 are imported bodies (no tree in SolidWorks either) and convert as imports; 2
  rebuild but don't match yet; the other 113 keep their imported solid with their tree recorded
  and the unconverted features marked TBD. Most common TBD: fillets, revolves, chamfers, Hole
  Wizard holes, mirrors.

## [0.12.0] - 2026-11-18

Folders in the vault, and imports that check the folder first.

### Added
- **Folders** in the vault window: a folder tree beside the designs, with New folder, Rename
  and Remove, and a Folder picker in each design's details (or drag a design onto a folder).
  Folders sort what the window shows; files stay where the import put them, so links,
  releases and the next import keep working. They are kept in `folders.json` and each
  change is a Git commit. A design starts in the folder its SolidWorks file came from.
- **Copy the folder's other files too**: untick it (or `--designs-only`) to import only the
  SolidWorks files.

### Fixed
- An import now checks the folder first and asks before going on (B-011) when it is a
  personal or whole-drive folder (Documents, Desktop, the user folder), holds few SolidWorks
  files among many others, is very large, or is a different project than the vault holds
  (whose designs the import would remove). The command line refuses unless given `--yes`.
- SolidCraft's own lock files (`.~name.lock`) are no longer imported.
- An import never overwrites the vault's own `folders.json`, `roles.json` or `workflow.json`.

### Results
- An import of a whole Documents folder (17.2 GB, 18 SolidWorks files among 19,238) was
  stopped and its copies removed; the vault's history was untouched. The check now refuses it.
- On a copy of a 40-design vault, folders were made, designs moved (picker and API) and each
  change committed. Dragging could not be checked with the test browser.

## [0.11.0] - 2026-11-18

Open in the SolidCraft window you already have.

### Added
- **Open** and **Open in SolidCraft** send the design to a SolidCraft window that is already
  open, through its local control channel (`doc.open`), instead of starting another window.
  SolidCraft puts it in a new tab and only ever replaces a blank design. A new window starts
  when none answers: none open, the channel turned off, an older app, or a stale token.
- `"reuse_window": false` in `~/.sw2sc-gui.json` always starts a new window.

### Results
- Tests use a stand-in control server: open sent with the token, fallback on no app and on a
  refused token. The SolidCraft window open on this PC answered a read-only request on port
  27878 with its token file.

## [0.10.0] - 2026-11-13

Open designs in SolidCraft.

### Added
- **Open in SolidCraft** on the selected design in the vault window.
- **Open** on each release: the release is pulled out of Git into a temporary folder first,
  so you see exactly what was released; changes there don't touch the vault.
- The window finds the SolidCraft app on the PATH, in its install folders and in a build in
  `C:\dev\solidcraft`, and uses the newest one. The `solidcraft` entry in
  `~/.sw2sc-gui.json` picks one yourself. Only designs the vault lists can be opened.

### Results
- The SolidCraft desktop app 0.40.1 was built from source on this PC (Rust 1.98.0, about 16
  minutes). It opened the vault's `Assem4` with all 23 links found.
- From the window, Open started SolidCraft 0.40.1 on the design, and Open on release A started
  it on the pulled-out copy. A path outside the vault was refused.

## [0.9.0] - 2026-11-12

Approver roles.

### Added
- `roles.json` in a vault names the **admins** (they change the roles) and the **approvers**
  (they release and reject). Anyone can still submit and start a new revision.
- **Four-eyes** rule (optional): an approver can't release something they submitted. A
  whole-assembly release then can't submit and release in one go; it lists what blocks it.
- Who is acting is the logged-in account (`DOMAIN\user` on Windows), never a typed name, in
  both the window and the command line. History records that account.
- A vault without roles stays open, as before. The first person to set roles up becomes the
  first admin. A vault always keeps at least one admin.
- Every change to the roles is a Git commit.
- Command line: `vault roles <vault>` shows them; `add-approver`, `remove-approver`,
  `add-admin`, `remove-admin` and `four-eyes on|off` change them.
- Window: "You are ..." with your roles; a Roles panel (admins can add and remove people and
  turn four-eyes on or off); Release and Reject show only for approvers, and everyone else
  sees who the approvers are.

### Changed
- `--by` is gone from the command line: the account is taken from the system.
- A damaged `roles.json` blocks releasing until it is fixed, rather than opening the vault.

### Limits
- This guards against mistakes, not against someone determined: anyone who can write the
  vault's files can change them. Git history shows any such change.

## [0.8.0] - 2026-11-12

Release a whole assembly.

### Added
- **Release with everything it contains**: releases an assembly and every part and
  subassembly in it that isn't Released yet. Parts go first, then the assemblies that use
  them. Items In Work are submitted and released in the same step, and their history says so.
  Items already Released are left at their revision.
- **Submit with everything it contains**: moves the assembly and everything in it that is In
  Work to In Review, for a team that reviews before releasing.
- Both show what they will do first and change nothing until confirmed. Both are all or
  nothing: one blocked item (Obsolete, or failed to convert) stops the whole step.
- One Git commit for the whole step, and a Git tag for each item released.
- Command line: `vault release-all` and `vault submit-all`, with `--dry-run` to preview.

### Changed
- The workflow checks a step, applies it in memory and records it once, so a single release
  and a whole-assembly release are recorded the same way.

### Results
- Slip-Pad `Assem4`: 40 items released in one step (one commit, 40 tags). After one part
  changed, the next release of `Assem4` released only the 4 items at rev B and left 36 alone,
  done from the window.

## [0.7.0] - 2026-11-12

Release states.

### Added
- Every part and assembly in a vault has a state and a revision: In Work, In Review,
  Released (and Obsolete when it leaves the source folder). `workflow.json` keeps them.
- Actions: submit (In Work to In Review), reject (back to In Work, with a reason), release
  (In Review to Released), and revise (Released to the next revision, In Work). Revisions
  count A, B ... Z, AA; a SolidWorks revision property is the first label when it has one.
- Rules: an assembly can't be released until everything it contains is Released.
- Import keeps the states. An item that changes, or that contains an item that changed, goes
  back to In Work; if it was Released, its next revision starts.
- Each change records who, when and a comment, and is a Git commit. Each release is also a
  Git tag, and `vault get` (or **Get this release** in the window) writes that release and
  everything it contained, exactly as released, to a folder.
- Command line: `vault status`, `vault submit`, `vault reject`, `vault release`,
  `vault revise`, `vault get`.
- Window: State and Rev columns; on the selected item, the action buttons with a comment and a
  name, what still blocks a release, each contained item's state, the state history and the
  releases.

### Fixed
- The window's server no longer shares its port with another server (B-017).

### Results
- Released the idler assembly and its four parts, then changed one part in the source. The
  re-import moved the part and the assembly to rev B In Work and left the other parts
  Released. Release A came back byte for byte, and SolidCraft found all its links unchanged.

## [0.6.0] - 2026-11-12

Vault window.

### Added
- `Vault.cmd` (double-click) or `python -m sw2sc gui` opens the vault window in the browser.
  It runs on this PC only: it listens on 127.0.0.1 and needs a token made for each run.
- Import a folder: Browse buttons open Windows' folder dialog, the options match the command
  line, and the import shows its progress. The last folders are remembered.
- Vault contents: search by name, part number or description, sort any column, and select an
  item to see its properties, everything it contains (with quantities through every level),
  where it is used, its conversion notes and the import history. Show in Explorer opens the
  vault or a design.
- `vault import --embed-subassemblies` keeps subassemblies inside each assembly, as before 0.5.0.

### Results
- Driven in a browser: imported the Slip-Pad tree into a new vault from the window, searched,
  and followed where-used and contains links. Requests without the token, with a wrong token
  or from another host name are refused (tested).

## [0.5.0] - 2026-11-12

Linked subassemblies.

### Added
- In a vault, a subassembly is linked to its own design instead of being repeated inside
  every assembly that uses it. It is one linked component, the form SolidCraft's Insert Design
  gives a linked assembly. Its geometry is a STEP assembly that places each of its parts with a
  mapped item (`stepasm.py`); a part placed many times is stored once in it.
- Assemblies import bottom-up, so each subassembly's design exists before its parent links to
  it. A loop between assemblies is reported and left embedded.
- Re-import follows the chain: a changed part reconverts its subassemblies and every assembly
  above them, and nothing else.

### Results
- Slip-Pad `Assem4`: 23 components instead of 39, 4 subassembly links. SolidCraft 0.40.1 opens
  it with no errors, finds all 23 links, and Update Links reads them all.
- `vault bom` multiplies through levels: 4 bobbin assemblies x 4 bearings = 16 bearings.
- GrabCAD tree: 167 designs, none failed. In the wheel loader, steam engine and office-suite
  assemblies SolidCraft finds every link (subassemblies included) and Update Links fails none.

### Limits
- SolidCraft shows a linked subassembly as one part today (F-022). Its parts stay listed in
  `vault.json`, `vault bom` and `vault where-used`.

## [0.4.0] - 2026-11-12

Vault import.

### Added
- `sw2sc vault import <source> <vault>`: converts a folder tree into a vault of SolidCraft
  designs. Folders are mirrored, each part and assembly becomes its own design, assemblies
  link to their part designs with SolidCraft's own link format, and other files are copied.
- `vault.json` and `VAULT.md`: the index of properties, revisions, uses and where-used.
- Git history: each import is one commit. Running it again converts only the changed files
  and the assemblies that link to them.
- `sw2sc vault where-used` and `sw2sc vault bom`, through all levels of nested assemblies.
- `docs/vault.md`.

### Changed
- STEP text no longer carries the time it was written, so the same part always gives the
  same design and an unchanged part shows no change in Git.
- A referenced part found in several folders resolves to the copy nearest the assembly.
- The validator checks design links.

### Results
- Slip-Pad tree: 40 designs in about 10 seconds. SolidCraft 0.40.1 finds every link, sees it
  as unchanged, and Update Links reads all of them.
- GrabCAD tree (7 projects): 167 designs and 100 other files, none failed. In the wheel-loader
  assembly SolidCraft finds all 15 links.

## [0.3.0] - 2026-11-12

Fillets.

### Changed
- Rolling-ball fillet surfaces are built from their definition instead of fitted through
  boundary points: the spine is solved to lie exactly at the blend offsets from both supporting
  surfaces, and each cross-section runs between the spine point's feet on those surfaces.
- Closest-point projection for every surface type, including fillets on fillets, cliff-edge
  fillets (a zero-radius blend stands for the cliff edge) and offsets.
- B-spline supports are continued along their border tangents, since a fillet can run past the
  patch its support is stored on.
- Intersection-curve edges are densified and each point is put exactly on both surfaces.
- Exact B-spline edge curves are trimmed to the piece the edge uses.

### Results
- In a 4-part check, fillet faces more than 0.1 mm from their edges went from 72 of 85 to 0.
- SolidCraft 0.40.1 reads 296 of 399 solids as closed (was 273); 142 of 185 part files come in
  fully closed (was 136). 42 of the remaining open solids are one part (Tyre, B-012).

## [0.2.0] - 2026-11-12

Geometry: parts now carry their solids.

### Added
- `parasolid.py`: reader for the Parasolid neutral-binary data inside SolidWorks parts, written
  from the published XT Format Reference, including the per-file schema edits newer versions use.
- `xtgeom.py`: Parasolid nodes to a neutral B-rep. Exact for planes, cylinders, cones, spheres,
  tori, B-spline surfaces and curves, lines, circles, ellipses, and offsets of those. Fitted
  B-splines for intersection curves, curves on surfaces, rolling-ball blends, swept and spun
  surfaces.
- `step.py`: STEP AP214 writer (millimetres). `nurbs.py`: evaluation, interpolation, trimming.
- `geometry.py`: finds bodies in `Config-N-Partition` and in `FeatureBodies/LocalBodies`
  (newer files keep one Parasolid part per body there).
- Each part component gets an Import feature holding its STEP text. `--no-geometry` skips it.
- `tools/check_steps.py` opens every STEP file in SolidCraft's CLI; `tools/selfcheck.py`
  measures edge-to-surface gaps without SolidCraft.

### Fixed
- ZLB streams over 1 MiB are split into chunks; all chunks are now read (B-006).

### Results
- All 186 sample part geometries parse to the last byte; 185/185 parts with geometry export to
  STEP and open in SolidCraft 0.40.1 without errors.
- SolidCraft reads 273 of 399 solids as closed bodies; 136 of 185 part files come in fully
  closed. The rest open as surfaces or with faces missing (see B-007 to B-010).
- 34,207 faces converted: 1,184 are fitted approximations, 28 left out.

## [0.1.0] - 2026-11-11

First version: structure migration.

### Added
- Clean-room readers for both SolidWorks containers: pre-2015 compound files (`cfb.py`) and the
  2015+ record format (`swfile.py`).
- Assembly tree from `COMPINSTANCETREE`: nested subassemblies, shared definitions, instance
  numbers, placements, hidden/suppressed/virtual/BOM flags.
- Feature tree, material and configurations from `KeyWords`.
- Custom properties from `docProps/custom.xml` (2015+) and OLE property sets (older).
- SolidCraft writer (format `solidcraft/28`): components, occurrences, hidden placements,
  component metadata and properties.
- Validator mirroring SolidCraft's open checks (`validate.py`).
- CLI: `convert`, `inspect`, `survey`. Unit tests.

### Results
- 207/207 sample files (40 Slip-Pad, 167 GrabCAD; 111 pre-2015, 96 2015+) convert and validate.
  See `logs/survey-0.1.0.md`.
