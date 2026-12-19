# Clean-room rules

This converter has to stay free of proprietary code and data, so anyone can use it without a SolidWorks licence.

## Allowed sources
- Public specifications: Microsoft MS-CFB (compound files), MS-OLEPS (property sets),
  ECMA-376 custom properties, and later the published Parasolid XT format reference.
- Our own study of sample files their authors published (GrabCAD downloads, CC BY-SA projects).
- SolidCraft's own source (Apache-2.0 / MIT) for the *target* format.

## Not allowed
- The SolidWorks API, SDK, Document Manager, eDrawings, headers or type libraries.
- Running SolidWorks (or any licensed CAD) to produce data or reference output.
- Code from other converters under GPL/LGPL/AGPL licences, or any leaked or proprietary code.
- Copying text or documentation from SolidWorks help.

## Other projects' code

Another converter's code, whatever its licence, is read only once its authors say how they learned the format and that fits the rules above (public specifications and study of sample files, no SolidWorks API, SDK or Document Manager). Until then only results are compared, on the same public parts. cadkit-kernel (github.com/civilkit/cadkit-kernel, MIT OR Apache-2.0, crates `ck-sldprt` and `ck-swedit`): its author says it was made clean-room (asked 2026-11-24). It may be read as a guide, and (the user's decision, 2026-11-26, the author having confirmed clean-room) its code may be ported where it solves a blocker: each ported function names its cadkit source path in a header comment ("ported from cadkit-kernel <path>, MIT OR Apache-2.0") and cadkit's MIT notice is kept in `THIRD_PARTY_NOTICES.md`. Every finding it leads to is credited here and in the working log ("with help from cadkit-kernel"). Ported so far: `ck-swedit/src/rib.rs` (a rib's wall from its own faces), `ck-swedit/src/hole.rs` (hole placement planes from the hole's own cylinders), `ck-sldprt/src/sketch.rs` (`entities` and the curve records of `build_sketch`).

### Findings from cadkit-kernel (credited)

- *With help from cadkit-kernel* (`ck-sldprt/src/ir.rs`): each face of the part's Parasolid body carries the attribute `FACE_ID_2001`, integers `[kind, feature id, stamp, 0, local index, ...]`. The feature id is the feature's id in `swXmlContents/KeyWords`; a face two features share carries one tag per feature. Their reading of `kind` from sample files: 40 an end cap, 74 a side, 72 a fillet face. The body's `LAST_BODY_MODIFYING_FEATURE_ID` names the last feature that changed it. Not yet used here; to be checked on our own samples before it is.

## How the formats were learned
Record each new finding here.

- **Pre-2015 files:** a standard compound file. Streams ending `__ZLB` hold a 16-byte GUID,
  u32 raw size, u32 packed size, then zlib data.
- **2015+ files:** a run of records. Each has a per-file 4-byte tag, `14 00 06 00 08 00`, u32 type,
  u32 checksum, u32 packed size, u32 raw size, u32 name length, the name with each byte's
  nibbles swapped, then raw DEFLATE data. Found by looking for the repeated marker in sample files.
- **`swXmlContents/COMPINSTANCETREE`:** the XML assembly tree. The transform layout was
  confirmed by matching 18 sample assemblies' stored bounding boxes exactly.
- **`swXmlContents/KeyWords`:** an XML list of features, sketches and dimensions.
- **`Contents/Config-N-Partition`:** length-prefixed ZLB blocks: a Parasolid partition (`PS`
  header, root WORLD) and a deltas file (ignored).
- **`Config-N-FeatureBodies/LocalBodies`:** newer files keep each body here as its own Parasolid
  part, each preceded by the body's name as a UTF-16 string.
- **ZLB chunks:** after the 16-byte GUID come repeated (u32 raw size, u32 packed size, zlib);
  data over 1 MiB spans several chunks.
- **Parasolid data:** read from the published "Parasolid XT Format Reference" (Siemens, 2006;
  kept in `samples/specs/`, not committed). Differences found in real files: base schema 13006
  has 9 LIST fields, not 12; node types 163/184 (helix forms) are the other way round; a cone's
  radius grows along +axis (checked on 98 cone faces). Fields added by newer versions come from
  the schema edits each file carries.
- **Parasolid colours:** an owner's `attributes_groups` chain can hold `SDL/TYSA_COLOUR` (faces)
  and `SDL/TYSA_COLOUR_2` (bodies). Its `REAL_VALUES` fields begin with three finite RGB doubles
  in the 0…1 range. Found by inspecting published sample parts; the values are carried to AP214
  `COLOUR_RGB` / `STYLED_ITEM` chains and checked by opening the resulting STEP in SolidCraft.
- **`Contents/Config-N-ResolvedFeatures` (feature tree, F-006):** a stream of serialized
  objects in the layout of the publicly documented MFC `CArchive` object format: a new class is
  `FF FF`, u16 schema, u16 name length, ASCII class name, then the object's fields; a later
  object of a class already seen is `0x8000 | class index`. Text is `FF FE FF` + u8 length (in
  UTF-16 characters) + UTF-16LE. Lengths are SI units (metres). Classes seen in a one-sketch,
  one-extrude part (`shaft_3x22mm`): `moProfileFeature_c` (a sketch, named `Sketch1`),
  `sgSketch`, `sgPointHandle`, `sgArcHandle` (the circle), `sgCircleDim`/`moLengthParameter_c`
  (its 3 mm diameter, stored 0.003), `moExtrusion_c` (`Boss-Extrude1`), `moEndSpec_c` and
  `moFromEndSpec_c` (end conditions), `ParallelPlaneDistanceDim_c` (its 22 mm depth, stored
  0.022). The same values also appear in `Contents/Config-0`. Found by searching the stream
  for the part's known dimensions as doubles.
- **Sketch entities (partly decoded, `PCB_v1`, a 100 mm square):** inside the sketch's
  `moProfileFeature_c`, each sketch point is a record with a u32 id, then `FF FF 1F 00 01`, a
  fixed run of fields, `00 00 F0 3F 1E 00` and the point's x and y as doubles in the sketch
  plane (metres). Here the points were (0.05, 0.05), (−0.05, −0.05), (−0.05, 0.05) and
  (0.05, −0.05). Point id 1 is the sketch's origin (0, 0). Newer files (SolidWorks version
  15000) put 8 more zero bytes between `F0 3F` and `1E 00`. A dimension's or relation's point
  handle h names point h + 1 (handle 0 the origin). Some sketches number their points one
  later (no point 3, point 1 a point on a circle, point 2 at the origin): there handle h names
  point h + 2. Found on a plate whose two 20 and 45 mm point-to-point dimensions measure 28
  and 43 mm read as h + 1 and exactly 20 and 45 as h + 2 (41 of 1408 sketches in the private
  set).
- **Ellipses (`sgEllipseHandle`):** only the points on an ellipse list its handle: one point on
  a whole ellipse, the two ends of a partial one. Its centre and the four ends of its axes are
  points of their own, listing nothing. Its record (a segment record like a line's) names its
  start and end point ids (equal on a whole ellipse) and, after a `F0 BF` double, further point
  ids that include the centre and the axes' ends; their order isn't decoded, so the ellipse is
  found from the points: a centre with two pairs of points opposite across it, at right angles,
  through the points on it. Found on two parts (a whole ellipse 300 × 80 mm cut from a door
  panel, a tab outlined by part of the same ellipse and a chord).
- **Lines come from the points:** after its x and y, each point lists the lines it lies on,
  as `<class tag> <u16 line id> FF FF FF FF 00 00 00 00` per line. The first point's first line
  sits right after the `sgLineHandle` class header (its `03 00` is line 3). Two points that list
  the same line are that line's ends. Checked on two rectangles (`PCB_v1`, 100 × 100, and a
  120 × 40 mould part): every edge comes out right.
- **Sketch plane: in the sketch chain.** Each sketch's `moSketchChain_c` holds a plane record:
  class tag, `02 00`, 41 zero bytes, u32 **plane feature id** (−1 when the sketch isn't on a
  plane, e.g. on a face), u32 save stamp, then within about 120 bytes the sketch's **rotation**
  as 9 doubles (rows: the sketch's x and y axes and its normal in model space), then 3 doubles
  (offset, zero so far). A Front Plane sketch stores no rotation (the identity). Checked on all
  three sample sets: plane name and rotation agree every time (Top: x→(1,0,0), y→(0,0,1),
  n→(0,−1,0); Right: (0,0,1), (0,1,0), (−1,0,0)). Feature ids come from each named record: the
  `FF FE FF` name, 7 zero bytes, a flag byte (0x40 or 0xC0), u16 id. The first plane record,
  before `moProfileFeature_c`, always says id 2 and is not the sketch's plane.
- **The 2 bytes after `moCompRefPlane_c`** (`2E 80 02 00` and so on) are the class tag of a
  common sub-record (the same one starts every folder and feature), not a plane reference.
- **Dimension records** (`moSkDimHandleValG2_c`, `moSkDimHandleRadial_c`) start with the sketch
  plane's normal as 3 doubles, then the dimension's anchor points in sketch coordinates.
- **`moTransRefPlaneData_c` (in `Contents/Config-0`):** the plane's display size (half-extents
  of the model, e.g. 11 mm and 1.5 mm for the 22 × 3 mm shaft), not its orientation.
- **`swXmlContents/Features`:** XML naming the files a part refers to and its external
  features, e.g. a Cavity's tool body (`swExtFeature`, type `XformStock`, its name and the
  assembly's path).
- **SolidCraft as a checker:** built from its open source to open our output. It is never used
  to read SolidWorks data.
- **Segment records (2015+):** the sketch's records with the point header but no coordinates.
  u32 curve id, `FF FF 1F 00 03`, …, `F0 3F`, 8 zero bytes, u16 start and u16 end point (point id
  − 1), u16 flag (0 = construction). Holds in some sketches only; used where at least half of a
  sketch's records give the ends of curves already read. Gives the construction lines a centre
  rectangle's relations name (Part K: the origin on both diagonals). A record's curve id isn't
  always the handle's: in an arc slot the centre arc's and the two lines' records say flag 0
  with ends that match those curves, ids one later; matched by their ends, these are
  construction.
- **Slots:** a straight slot's two end arcs and an arc slot's arcs list a handle tag the sketch
  doesn't know as an arc's (sgArcHandle brought in inline in an earlier sketch, the tag numbered
  as another class here). Each lists two points, and a point of the sketch lies as far from
  one as from the other: read as arcs. Their centres: the point the neighbouring curves say
  (a line from an end to it, or a neighbouring arc tangent there). Found on parts with a 33 ×
  8 mm slot and arc slots (centre arc 20 and 42 mm, width 8 mm).
- **Offset dimension (`sgSkOffsetDim`):** a value and no handles; the offset loop is the one its
  curves' relations don't hold. Written as parallel + distance and concentric + tangent.

- **Point record marker, older files:** files saved before about 2010 write `FF FF 07 00` where
  later ones write `FF FF 1F 00`; the rest of the record (`F0 3F 1E 00`, x, y, handle list) is the
  same. Found from the files.
- **Arc tag that is the line class:** where a sketch brings `sgLineHandle` in inline (curve id 1)
  and the next points name that edge under the tag the numbering gives `sgArcHandle` (also id 1),
  every "arc" under that tag has two points and no centre: the tag is the line class (A2773 bolt,
  its segment records give the same point pairs). Found from the files.
- **Centre point with an inline class:** a point record can carry an inline `moTempAxisRef_w`
  class after its `80 BF`, pushing its coordinates ~370 bytes on (figure 1); not used yet.
- **Curve records index points by position** (with help from cadkit-kernel
  `crates/ck-sldprt/src/sketch.rs`, MIT): a curve record's two ends, and an arc's or circle's
  centre (first of six u16 at +20, the second being `FFFE`), are positions in the sketch's list of
  point records, not point ids. Checked on the A2773 bolt (hexagon + circle), connecting rod, figure 1.
  A point id can be written twice; the first record is the sketch's point.
- **Fillet/chamfer edge groups with non-sequential own-face numbers:** each edge also has a group
  headed `04 00 00 00 00 02 00 00`, followed by four face references. The first is within 40 bytes
  after the 8-byte header; later references do not have fixed 20/24-byte spacing. Direct evidence:
  a CTC 02 Fillet3 group has references at +30, +74, +118 and +162 bytes from the header, and an
  FTC 06 Fillet2 group at +30, +74, +126 and +178 (the same in its 2015 and 2018 saves). The old
  4 × 24-byte collection window missed the fourth. A header-shaped run inside a reference is not a
  group: its supposed first reference begins inside the 8-byte header itself. Reading four sequential
  references with gaps of at most 72 bytes yields 46 distinct edges for CTC 02 Fillet3 and 18 for
  FTC 06 Fillet2. Found from the public sample files; no external implementation was used.
- **Extrude end type, mid-plane only (F-035):** `moEndSpec_c` stores its type as a u32 sixteen bytes
  into the object (after the class declaration for its first object, or after its class token later).
  The record starts `00 00 01 00` in the checked mid-plane cases, followed by 12 zero bytes and
  `06 00 00 00`. Type 6 is mid-plane: the listed depth is the total distance about the sketch plane,
  so it becomes SolidCraft's `direction: symmetric`, `convention: total_distance`. Checked directly
  against the raw records of NIST FTC 10 (75 mm) and public sample extrudes of 55, 20, 6, 4 and 3 mm;
  their type-0 blind counterparts store zero at the same offset. Other end types are not decoded by
  this reading. Layout identified with help from cadkit-kernel `crates/ck-sldprt/src/sketch.rs`
  (`object_word`, MIT OR Apache-2.0), then checked against these public files.
- **Linear-pattern `FIX_n` dimensions:** some patterns have no `D1` count or `D3` spacing in
  `swXmlContents/KeyWords`; they have exactly two dimensions named `FIX_n` instead. In ten linear
  patterns across two public saves of the same design family, the lower consecutive number is the
  spacing and the next number is the instance count: 20 mm and 2 throughout. The reader accepts only
  one consecutive numeric pair with a positive spacing and a positive integer count, so unrelated or
  ambiguous `FIX_n` records stay unread. Found from the public sample files; no external code used.
- **Split-tool profile references:** a split can contain a `moCompProfile_c` whose feature reference
  names its sketch (at +106 bytes from the object record in the checked public sample). This confirms
  the sketch association directly rather than inferring it from proximity. Only one of the 15 unread
  split features in the full public batch has this layout, so it is recorded as evidence but not yet
  made a production shortcut. The others need their face/surface tool references decoded instead.
- **Straight, uniformly spaced curve patterns:** `moCurvePattern_c` uses KeyWords' `D1` instance
  count and `D3` spacing in the two checked public cases. Each pattern record directly references
  the feature id of an earlier, otherwise-unused sketch containing exactly one nonzero line and no
  arcs or circles. Accept only a unique referenced candidate. The line and its selected sketch plane
  give the model-space direction; forward and reverse are both candidates. These straight paths are
  equivalent to a linear rectangular pattern, not a general curve-driven pattern. Two other public
  cases have a count but no spacing and remain TBD. Found from the public records; no external code.
- **Saved arc sense and repeated-sketch contours (B-026):** cadkit-kernel's
  `crates/ck-sldprt/src/sketch.rs` explicitly says arc direction is not stored in the checked raw
  records; its `sense` field is not that direction. I resolve direction only from the part's own
  Parasolid circular edges: `same_sense` and the circle normal against the sketch normal determine
  counter-clockwise storage. Saved endpoints must resolve to existing sketch points; no point is
  invented. A full saved circle can similarly select an existing sketch point as a misread circle's
  centre when another existing point lies at its saved radius. `FACE_ID_2001` side faces identify
  which raw sketch loops belong to each repeated boss/cut. The shared-sketch clone is copied only
  after these corrections and each use filters its own curves and related constraints. Confirmed on
  a private sample; no private name, path, dimensions or geometry are recorded.


- **Repeated sketch dimension parameters (B-028):** a dimension's first parameter can be stale;
  the later parameter of the same name within that dimension carries the current value. Handles
  belong only to the interval before the next D… parameter or the relation list. Repeated handles
  are duplicates. R/Ø and MOD-DIAM metadata are usable only when the shown value, one raw parameter
  and an existing circle/arc all agree. Point references use ordered interpretations: ID+1, direct IDs only when that has no match,
  then zero-based record positions only when neither ID reading matches. A zero handle may name the
  origin directly. Each accepted reading gives exactly one constraint agreeing with the stored value;
  interpretations are never mixed to manufacture ambiguity. The approved cadkit-kernel
  `ck-sldprt/src/sketch.rs` supports record positions. Sparse and arc-only handles that fit no complete
  reading remain unresolved. Evidence came from raw records of a private part, with no private identifiers or
  measurements published. Contour filtering must renumber curve references, retain required
  reference lines as construction geometry and remove unused points.


- **`edgeRadiusObject_c` named fillets (B-029):** three independent private models contain named
  records of this class whose feature IDs and KeyWords type identify them as Fillet features. Their
  radius parameter and face-reference layout agree with the working `Fillet_c` records in the same
  files. The reader maps this class to fillet only when the named feature's saved type confirms it;
  unnamed records and other feature types are not reclassified. No radius is inferred from nearby
  geometry. No private names, values or geometry are published.


- **Parallel-line distance (`sgLLDist`, B-028):** a checked private model stores two distinct line
  handles whose lines are parallel; the saved value equals their perpendicular separation. Write
  `parallel` plus one endpoint-to-line distance only when that exact geometry holds. A different case
  has only one resolvable line and is not converted. No separation is inferred from line length or
  guessed from the model's appearance. No private dimensions or geometry are published.


- **Dimension handle tag range (B-028):** raw handle tags use the full high-bit range, not only
  `0x80` as their high byte. The dimension reader's byte-by-byte scanner incorrectly rejected tags
  such as `0x81…`, while the relation reader's existing pattern already accepted them. Accepting
  the full high-bit range restores circle, point and line references in several private models.
  Synthetic tests include a `0x81…` line handle in both implementations. A separate point-line case
  still names `LineHandle 0` without any corresponding line record in the sketch's raw entities;
  no reference line or axis is invented for it.


- **Angular dimensions (`sgAnglDim`, B-028):** two distinct resolved line handles and an exact
  directed angle match can become SolidCraft's angle constraint. Its constraint value is radians;
  its model parameter uses degrees. Duplicate handles are collapsed. A different checked case has
  an unresolved second line and is not converted. Synthetic tests use generated geometry, not
  private dimensions or model data.


- **Saved point order and external point records (B-037):** the general entity reader finds some
  points whose inline external classes put their coordinates beyond the legacy point scanner's
  fixed window. Merge those already-decoded points instead of inventing replacements, and retain
  the original record order when contour filtering removes unrelated points. Positional dimension
  handles can be zero-based or one-based; references are accepted only when their stored measure
  agrees exactly. Curve references needed by line-distance, angular and point-line dimensions are
  retained as construction lines only when they are not selected profile edges.

- **Dimensions without a usable class header (B-031):** following the current cadkit-kernel
  `ck-sldprt/src/sketch.rs` (MIT OR Apache-2.0), an otherwise-unread parameter can be classified
  from fully decoded operand types and an exact measure. Point handles index the full raw point
  record list, including unlocated records. A recovered reference is normalized to the same point
  in the working sketch only when its ID and coordinates agree; ambiguous or mismatched records
  stay unread. Later parameter objects can inherit an explicit class only when their raw handle
  types are compatible. A drifted point-handle tag may also be estimated from declared point/curve
  tag spacing and tags observed in saved relations. No model-specific class or value is assigned.

- **Sketch relation readings (B-032):** the normal `ID+1` point reading is kept whenever it
  produces a valid relation. Otherwise direct IDs, zero-based positions and one-based positions
  are tried, and a fallback is written only when exactly one reading satisfies the saved relation's
  geometric checks. Multiple valid but different readings are ambiguous and are not written.


- **Relation-defined reference lines and circles (B-039):** an unresolved `sgLLDist` line handle can
  be reconstructed only from saved incidence and orientation relations. At least two distinct
  collinear incidence points, or one incidence point plus a horizontal/vertical relation, are
  required; every `sgLLDist` using that reference must match exactly. When both handles are
  unresolved they are recovered jointly and exactly one valid combination must remain. Emitted
  references are construction lines only. A diameter dimension whose missing circle is fixed by
  two saved intersections can likewise become a construction circle only when both points validate
  on resolved circles, share an existing centre, and their separation equals the saved diameter.

- **Arc-centre distance operands (B-034):** `sgPntPntDist` with two resolved arc handles can be a
  centre-to-centre distance, and `sgPntLineDist` with one resolved arc and one line can be the arc
  centre's perpendicular distance to that line. Both are written only on exact agreement with the
  saved value. A unique saved line length may also supply a generic point-distance record, but
  ambiguous length or radial-gap cases remain unresolved.


- **Through-all both ways (`moEndSpec_c` type 9):** the saved end type is kept on the feature and
  written as a symmetric through-all extrude in Python and Rust. This follows the fixed end-type
  word sixteen bytes into the `moEndSpec_c` object; it does not infer direction from the solid.
  Public type-9 files keep their previous outcomes, and the matched private sample is unchanged.

- **Offset from surface (`moEndSpec_c` type 5):** the saved offset distance is used as the extrude
  extent against the end face found by the existing face search, in Python and Rust. Until a
  `to:<feature>` face choice exists the design stays pending rather than guessing an extent. On the
  private type-5 set, before/after outcomes show no lost conversions, one former timeout now
  converts, and three searches build a full feature tree where none did before; the matched
  dimension census and the native regression subset are unchanged.

- **Placed-tree renumbering (B-038):** when a rebuilt tree is numbered after the part's own ids
  and placed in its component, every feature-to-feature reference follows the renumbering — the
  feature's sketch, a hole's sketch, a fillet's edge names, and a mirror's or pattern's repeated
  features. The repeated-features list was the one reference not remapped; it is a fixed layout
  rule of the converter's own design JSON, not new file decoding.
- **Sheet metal (2019-2022 files, from studying the user's own parts and SolidCraft's output):**
  KeyWords lists the template's (`moTemplateSheetMetal_c`) thickness under a name in the
  document's language, the bend radius as `R<value>`, the K-factor as a fraction; the first
  `moSheetMetal_c` lists the body's thickness where it overrides the template's. A base flange
  (`moSMBaseFlange_c`) uses the sketch before it; D2 is an open contour's depth both ways. An edge
  flange (`moEdgeFlange_c`) lists its angle (`90°`) and height; its edge is named by the face
  references of the bend after it (`moThinOffsetSurfIdRep_c` + `moThinClosingSurfIdRep_c` on an
  open contour, `moEndFaceSurfIdRep_c` + `moFromSktEntSurfIdRep_c` on a plate). Evidence: the
  rebuilt parts match the solids SolidWorks saved (volume, area, box).
- **Sheet metal without a template (older files):** some parts have no `moTemplateSheetMetal_c`;
  the first `moSheetMetal_c`, before the base flange, holds the only settings. KeyWords lists its
  bend radius as `R<value>` and its thickness under the document's own name for it (`R11`, `6`).
  Evidence: of the first 80 parts of the private set, 21 are such parts; all list both values.
- **Edge flange on a tab:** its references name the tab's faces (the tab is a plate of its
  own), and each group may name the side from the tab's sketch first, then the sheet face
  (`moFromSktEntSurfIdRep_c`, `moEndFaceSurfIdRep_c`, then the two faces at the edge's ends);
  the first group shows which order the flange uses.
- **Class count drift:** a type in KeyWords read as several classes shows records given the
  wrong class: in a quarter of the private set, 4 tabs read as sketch bends, 4 edge flanges as
  base flanges, one as a fillet. In one part the count was 11 short before the base flange, and
  the correction for drift moved the nearest class (a sketch bend) onto the tab's number instead
  of the base flange class.
- **Name stems tell the class:** SolidWorks names a feature after its type and a count
  (`Base-Flange1`, `Base-Flange2`), so a named object under a tag the count doesn't know is of
  the class whose objects share its name's first word, where the count is short of it. The drift
  then happened after the last class an object confirmed (an object of the right kind under the
  tag the count gave that class), and every class brought in since moves. Two classes can share
  a stem (an attribute and its body: `BodyAttrib`), so only a count that is short is corrected
  this way. A record named as a dimension (`D2`) that KeyWords doesn't list as a feature is a
  dimension's object under a drifted tag. Evidence: on a quarter of the private set, features
  not read fell from 144 to 80 and classes that don't fit KeyWords' type from 28 to 13.
- **The type tells the class too:** KeyWords' type for a feature name (`R8` is a `Fillet`)
  joins names that share no stem. A fillet named `Fillet1` was written under a tag 43
  classes past the count's `Fillet_c`, with the same bytes after its name as the class's first
  object (`R8`); the count gave that tag to `edgeRadiusObject_c`, whose objects never carry a
  name. So a named object under the tag of a class that never shows names, whose type is an
  earlier class's, marks drift as well (in one part 123 classes short at a linear pattern). A
  folder's end marker (`Annotations1___EndTag___`) has the folder's type but a class of its own.
- **Closed corner (`moCornerFeat_c`):** KeyWords lists no dimension for it, and its record's
  numbers are the same in every part studied (8 corners in 6 parts); its gap and kind aren't
  read. The faces it extends are referenced after it (`moEndFaceSurfIdRep_c` and the like, of the
  flanges and tabs it joins). Evidence for the geometry, from a part with one edge flange (30°)
  on four edges and four closed corners, against SolidCraft's own corner closing: the flanges'
  end faces match exactly; SolidWorks also carries the bends past the plate's edge (about 1.4 mm
  each) and shortens the legs by as much.
- **Face records with the axes as columns:** some sketch face records (`moFaceRefPlnData_c`)
  write the sketch's axes as the matrix's columns: the x read is not in the face. Evidence: the
  rows of the transposed matrix give x in the face and the record's own normal as the third.
- **Assembly mates (`Contents/Config-<n>-MatesList`):** an MFC archive that goes on from the
  feature stream's count. A mate is an object of a class named after its kind (`moMateCoincident`,
  `moMateConcentric`, `moMateParallel`, `moMateDistanceDim_c`, `moMateSlot`,
  `moMatePlanarAngleDim_c`, `moMateSymmetric` …), followed by its feature part and its name. For
  each side it names, a face description (`moFacetedData_c`: the face's id in the part's history,
  such as `moFromSktEntSurfIdRep_c,<feature>,<sketch entity>`, and the instance as it was named
  when mated, `part-1@assembly`) and the geometry: a plane (`moAbsoluteRefPlnData_c`: a point and
  the normal in metres, in the assembly's frame, then the same in the part's frame) or a cylinder
  (`moRefCylinder_c`: a point on the axis, the axis, the radius). The distance or angle and which
  way the faces look follow from the two geometries: on a test assembly with 11 mates (built by
  hand in SolidCraft beforehand), every kind, side, offset (3, 3, 10, 22 mm) and orientation read
  this way matched. The walk through this stream misses objects, and its count falls short by up
  to 65 classes, never past: so a mate is found by its pattern (a tag, the feature part's tag as
  the first mate shows it, its name; a dimension's object, named `D1`, has the same pattern under
  its own class), and a tag is the mate class brought in last before it whose number the tag is at
  or past. Planes and cylinders are found by their tag the same way: of the tags at or a little
  past the class's number, the one the geometry follows most often. Over 436 assemblies, 9,447
  mates: 6,595 (70 %) read with both sides. Most of the rest name a reference plane (a part's or
  the assembly's front, top or right plane) on one side, written as a different structure that
  isn't read yet.

### Opposing boss depths in the public Ampoule issue

In the decompressed feature stream, the final boss has two 621-byte length parameter
payloads at decimal offsets 37744 and 39214. Both contain the little-endian double
0.010 m at +28. At +89 the first stores +0.010 m and the second -0.010 m.
The earlier single extrusion at 9746 has only one such depth. Its negative sign
alone does not imply a two-sided extrusion. These offsets describe this sample only.
A 20 mm symmetric total span puts the pins at Y = -10 and +10 mm. The saved
solid confirms the result independently. Unequal sides cannot use this centered rule.

The public T06 sample in issue #6 has a `moEndSpec_c` type 0 and two length
parameter payloads at offsets 14917 and 16577. At +32 they contain 0.010 m and
0.004 m. At +95 their signed copies are +0.010 m and -0.004 m. Writing the two
distances puts the block between Y = -4 and +10 mm. The rebuilt solid passes
two-way comparison against the saved solid. The offsets describe this sample only.

### Extrude end references to points and planes

The public issue #5 samples contain `moEndSpec_c` types 3, 4 and 5.
For a point end, `moPointRef_w` is followed by `moCompSketchEntHandle_c` and
`sgPointHandle`. In the checked layout the sketch feature id is a u32 at +81
from the component handle's data start. The point handle repeats the local u32
id at +10 and +14. The reader requires the repeated ids to agree and resolves
the point through the named sketch's frame.

For a plane end, `moPlaneRef_w` names a `moCompRefPlane_c` reference.
The referenced plane's frame supplies a candidate axial distance when its
normal is parallel to the sketch normal. The checked plane record contains a
translation whose interpretation in the plane frame gives the expected
position. The reader also tries the stored translation in model coordinates.
For type 5 it considers both signs of the saved offset. Each candidate must
pass the usual geometric comparison with the saved solid. The public issue
samples verify the point, plane and offset cases in both implementations.
The current span representation cannot describe an angled end plane.

### Up-to-next and thin cuts

The public issue #7 sample carries end-spec type 2 and no blind depth. A
through-all cut can remove material beyond the next wall. For a planar next
face parallel to the sketch, the reader projects the face point onto the
sketch normal. The search tries the resulting lengths in both directions and
requires the usual geometric comparison. Curved and angled end faces remain
unresolved by this length representation.

The public issue #8 sample has a plain extrusion class in the feature reader,
but the feature window contains a `moThinOffsetSurfIdRep_c` record. KeyWords
provides D1 for depth and D5 for wall thickness. The reader uses the record
and D5 to recognize a thin cut even when the feature name is localized. The
search checks centred and one-sided thickness placements. A missing thickness
leaves the feature pending.

Volume, area and bounds can be identical for cuts on opposite sides of a
part. Single-body centre of mass provides an additional rejection check and
forms part of the search key. Final acceptance still requires two-way
geometric differences or exact face evidence.
