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
- Consulting or citing SolidWorks vendor manuals and help pages for format or implementation findings.

## Other projects' code

Another converter's code, whatever its licence, is read only once its authors say how they learned the format and that fits the rules above (public specifications and study of sample files, no SolidWorks API, SDK or Document Manager). Until then only results are compared, on the same public parts. cadkit-kernel (github.com/civilkit/cadkit-kernel, MIT OR Apache-2.0, crates `ck-sldprt` and `ck-swedit`): its author says it was made clean-room (asked 2026-11-24). It may be read as a guide, and (the user's decision, 2026-11-26, the author having confirmed clean-room) its code may be ported where it solves a blocker: each ported function names its cadkit source path in a header comment ("ported from cadkit-kernel <path>, MIT OR Apache-2.0") and cadkit's MIT notice is kept in `THIRD_PARTY_NOTICES.md`. Every finding it leads to is credited here and in the working log ("with help from cadkit-kernel"). Ported so far: `ck-swedit/src/rib.rs` (a rib's wall from its own faces), `ck-swedit/src/hole.rs` (hole placement planes from the hole's own cylinders), `ck-sldprt/src/sketch.rs` (`entities` and the curve records of `build_sketch`).

### Findings from cadkit-kernel (credited)

- *With help from cadkit-kernel* (`ck-sldprt/src/ir.rs`): each face of the part's Parasolid body carries the attribute `FACE_ID_2001`, integers `[kind, feature id, stamp, 0, local index, ...]`. The feature id is the feature's id in `swXmlContents/KeyWords`; a face two features share carries one tag per feature. Their reading of `kind` from sample files: 40 an end cap, 74 a side, 72 a fillet face. The body's `LAST_BODY_MODIFYING_FEATURE_ID` names the last feature that changed it. Not yet used here; to be checked on our own samples before it is.
  Checked on our own samples: kind 72 faces carry the id of the fillet or chamfer that made them.
  The rebuild search uses a chamfer's flat ones to check which edges it was made on (the record
  names the edges; the faces only choose between readings of those names, and add an edge the
  numbering missed). An edge the record still lists can belong to a later chamfer's face instead.

## How the formats were learned
Record each new finding here.

- A Toolbox part's configuration name is its designation (`ISO 4762 M8 x 45 - 28N`,
  `Washer ISO 7089 - 10`), read in public GrabCAD parts; assemblies name the Toolbox files they
  use by path.
- Equal-circle relations can corroborate a unique alternative centre when only one
  of the two radii can be recovered from the sketch's recorded points. A complete
  permutation of centres can also be recovered from independently dimensioned
  radii. Both readers retain the original interpretation when the evidence is ambiguous.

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
  15000) put 8 more zero bytes between `F0 3F` and `1E 00`. The u16 `1E 00` is a set of bits: in some
  records one or two of bits 2 to 4 are clear (`0E`, `12`, `1A`, `16`), and x and y follow all the
  same. What the bits mean is not known. In 3D sketches, read elsewhere, `0E` is common and z follows. A curve's record has its two ends there, then its flag (0
  or 1), two zero bytes and the double 1 or −1. Curves name their ends by place in the list of point
  records, so a point missed there moves every later end by one. A dimension's or relation's point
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
  as 9 doubles and 3 translation doubles. A Front Plane sketch stores no rotation (the identity).
  A nonzero translation can represent the inverse transform's origin, computed as the negative
  product of the recorded rotation rows and translation. Both readers retain the direct and
  transposed frames and the inverse-translation alternatives for the rebuild check. A checked
  public example required the inverse translation to align its second feature's 12 tagged planes.
  Its complete rebuild remains unverified. For standard planes, three sample sets showed
  agreement between plane name and rotation (Top: x→(1,0,0), y→(0,0,1),
  n→(0,−1,0); Right: (0,0,1), (0,1,0), (−1,0,0)). Feature ids come from each named record: the
  `FF FE FF` name, 7 zero bytes, a flag byte (0x40 or 0xC0), u16 id. The first plane record,
  before `moProfileFeature_c`, always says id 2 and is not the sketch's plane.
- **What the chain names:** `moSketchChain_c` starts with a `u16` count and that many `u32` segment
  numbers, the number before a curve record's id, in the order the curves run. In 289 of 299
  sample sketches with a chain every number is one of the sketch's curve records; in 281 of those
  the chain is one curve or each curve starts where the one before ends. A sweep's path is the chain of its path sketch, which can hold other
  curves besides. The numbers were taken for point ids before.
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

- **Handles by record position:** in newer files a dimension's or relation's point handle h is the
  h-th of the sketch's point records, the numbering curve records use for their end points, so it
  counts records that are not drawn points. A line handle is the curve record's number, for a whole
  sketch at most one off the reader's. Used only where two or more distances of the sketch with
  different values measure exactly right and no unwritten one contradicts it. Derived from our own
  comparison of stored values with the coordinates in the public NIST parts.
- **Distance class is not the direction:** a horizontal distance can be stored as a vertical or plain
  one, and an angle (radians) as a line or point distance. The stored value and the coordinates
  decide, when exactly one direction fits.
- **Reference points:** a point record that names another object, with a class tag where a drawn
  point has `00 00`, stands for a vertex or the origin outside the sketch. It has no flag. In 80 of
  86 NIST sketches that declare `Point1@Origin` exactly one lies at (0, 0). Written as fixed.
  In four other sketches the one reference point keeps another place. In the two that dimension from
  it, all four distances measure exactly from (0, 0) and none from the place kept, so it is the
  origin there too. The other two have no such distance and keep the recorded place.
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
- **Coincident arc centres in closed profiles:** the point-handle reading and the curve records
  can name different point IDs at the same location. When recovering a complete, closed set of
  non-construction curve records, an arc with the same endpoints can match a handle arc whose
  centre is within the sketch tolerance of the recorded centre. Distinct centres and incomplete
  contours remain unresolved. The record IDs are retained in their own namespace.
- **Fillet/chamfer edge groups with non-sequential own-face numbers:** each edge also has a group
  headed `04 00 00 00 00 02 00 00`, followed by four face references. The first is within 40 bytes
  after the 8-byte header; later references do not have fixed 20/24-byte spacing. Direct evidence:
  observed groups include references separated by more than 24 bytes, including groups
  preserved across saves. The old 4 × 24-byte collection window missed later references. A header-shaped run inside a reference is not a
  group: its supposed first reference begins inside the 8-byte header itself. Reading four sequential
  references with gaps of at most 72 bytes retains the later edges. This was checked directly
  against the public file streams.
  In a 120-part public sample, 16 selections had a different reading from these groups than from
  the flat reference run. The readers retain both interpretations when they differ. The rebuild
  tries the original selection first and bounds the extra grouped candidates. The final shape
  comparison still determines whether a candidate is accepted.
- **Lists of faces in a fillet:** each list has the header `<n> 00 00 00 00 <02 or 03> 00 00`, a
  u32, 16 bytes and 2 zero bytes, then its face references. n is 4 for an edge (two faces, two
  ends) and more for one of the fillet's own faces: the face, then the faces around it in turn (a
  side, an end, the other side, the other end). Some fillets list the faces before the edges; the
  selection is then the edge lists up to the first one repeated. Checked on the public NIST
  parts: in the fillets read right before, the edge lists give the same edges.
- **Faces named by number in old files:** each object is written in full once, and later uses give only its
  number: a u16 below 0x8000. Each class name written and each object takes the next number of the stream. A
  selection is the round's own faces, a u16 count, then that many lists of four words, each a face or a number.
  A face first written by the feature that made it takes its number from the records before it; this is exact
  before the first fillet or chamfer and close after it. From our own comparison: a save record kept from an
  older save has 5 more bytes before its last text, a face reference can end `FE FF FF FF`, and a list can hold
  more before the next one. Between the class tag and the feature reference stands a number too, where newer files have two zero bytes.
  A feature reference can hold a save record with the folder and name of a file; later ones give its number.
  The edges the round made follow, each with the number of its list. From our own byte comparison: in one
  file with 28 fillets the numbers resolve in 24, and two stay out because the faces they name are first
  written elsewhere. A radius dimension also shows its value after the text `R`:
  `FF FF FF FF`, the value, `08 00 00 00 10 00 00 00`, 8 bytes, the value again. It equals the named size
  in all 449 fillets that have one size and both.
- **Full round fillets:** a `Fillet_c` that KeyWords lists without any dimension has exactly three of
  those face lists, each headed `<n> 00 00 00 00 03 00 00`: one side, the other side and the face
  between them, each with the faces around it in order. The third borders both others, which gives
  the two edges it takes away. From our own comparison of the unread fillets of 20 parts: 30 of 73
  have this layout.
- **End faces in fillet and chamfer selections where the end-face class isn't named:** the class tag
  of a face reference stands for one kind of face throughout a file, but one selection rarely shows
  which. Taken over every fillet and chamfer of the file, a tag with an entity number above 1 is a
  sketch entity's, and so is a tag that names a face of another fillet or chamfer (those faces are
  numbered 1…N, one per edge). Only the remaining tags, numbered 0 or 1, are end faces. Read one
  selection at a time, four of the 11 public NIST parts had references with numbers above 1 taken
  for end faces. Checked against their raw records.
  The end of one region of an extrude is written with 0 or 1 and then the region's number, from
  100000. From our own count over the local parts, in the selections that name the class such a
  reference is always an end-face class (`moEndFace3IntSurfIdRep_c` among them), never a sketch
  entity's, and in the others it never has a number above 1. So it is an end whatever else its tag names.
  Compared with the faces of the saved solids of 199 parts, 491 of 510 such tags name one kind of
  face throughout. Face 0 of a boss or cut is an end in 270 of 271 cases, so a tag that names one is
  the end class, also where its references carry other trailing words or a feature that isn't read
  numbers faces of that class higher. Two classes that name one face number of one boss or cut are
  different kinds of face, so where one numbers sides above 1 the other names ends, even if it also
  names faces of a fillet. This applies in 83 files and agrees with the other evidence in 82.
- **Extrude end type, mid-plane only (F-035):** `moEndSpec_c` stores its type as a u32 sixteen bytes
  into the object (after the class declaration for its first object, or after its class token later).
  The record starts `00 00 01 00` in the checked mid-plane cases, followed by 12 zero bytes and
  `06 00 00 00`. Type 6 is mid-plane: the listed depth is the total distance about the sketch plane,
  so it becomes SolidCraft's `direction: symmetric`, `convention: total_distance`. Checked directly
  against raw records with several different stored depths;
  their type-0 blind counterparts store zero at the same offset. Other end types are not decoded by
  this reading. Layout identified with help from cadkit-kernel `crates/ck-sldprt/src/sketch.rs`
  (`object_word`, MIT OR Apache-2.0), then checked against these public files.
- **Linear-pattern `FIX_n` dimensions:** some patterns have no `D1` count or `D3` spacing in
  `swXmlContents/KeyWords`; they have exactly two dimensions named `FIX_n` instead. In ten linear
  patterns across two public saves of the same design family, the lower consecutive number is the
  spacing and the next number is the instance count: 20 mm and 2 throughout. The reader accepts only
  one consecutive numeric pair with a positive spacing and a positive integer count, so unrelated or
  ambiguous `FIX_n` records stay unread. Found from the public sample files; no external code used.
- **Split-tool profile references:** in the checked direct `moCompProfile_c` layout, a class
  tag and the `02 00` marker precede a record marker of 18000 at +81 bytes and the referenced
  feature id at +85. Both readers accept a unique earlier sketch with that id and a usable
  straight line. An extra class tag, unknown marker, conflicting reference or missing sketch
  leaves the tool unresolved. A newly resolved earlier sketch is searched only when it has
  one straight non-construction line and no arcs or circles. Existing last-sketch paths remain
  available. A `moSingleFaceRef_w` wrapper can name a face of an earlier feature. The search
  uses the corresponding planar face of the rebuilt prefix and accepts a single distinct plane.
  End indices are checked against the start or far end for extrusions and revolutions.
  Ambiguous planes and unknown references remain unresolved. Rebuilt geometry and piece
  selection remain subject to the normal verification gate.
- **Straight, uniformly spaced curve patterns:** `moCurvePattern_c` uses KeyWords' `D1` instance
  count and `D3` spacing in the two checked public cases. Each pattern record directly references
  the feature id of an earlier, otherwise-unused sketch containing exactly one nonzero line and no
  arcs or circles. The observed profile reference contains a class tag, version 2, 39 zero bytes and
  the sketch ID. Accept only a unique candidate with that record layout. An ID appearing elsewhere
  in the feature does not establish a path. Read dimensions only from the pattern's own KeyWords
  element. The line and its selected sketch plane
  give the model-space direction; forward and reverse are both candidates. These straight paths are
  equivalent to a linear rectangular pattern, not a general curve-driven pattern. Two other public
  cases have a count but no spacing and reference a line rather than an eligible bounded sketch.
  Their spacing and orientation remain unresolved. Found from the public records; no external code.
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

  A separate layout has two dimensions naming the same missing line. Each known line also has
  a dimension to an independently recorded parallel line on the opposite side, at twice the
  distance. When both pairs establish the same midline, the reader adds a construction reference
  for the missing handle. It requires distinct distances, parallel geometry, matching saved
  measures and no conflicting line record or relation. The midline is a geometric reference;
  the original handle's identity is not established by this rule.


- **Dimension handle tag range (B-028):** raw handle tags use the full high-bit range, not only
  `0x80` as their high byte. The dimension reader's byte-by-byte scanner incorrectly rejected tags
  such as `0x81…`, while the relation reader's existing pattern already accepted them. Accepting
  the full high-bit range restores circle, point and line references in several private models.
  Synthetic tests include a `0x81…` line handle in both implementations. A separate point-line case
  still names `LineHandle 0` without any corresponding line record in the sketch's raw entities;
  no reference line or axis is invented for it.


- **Angular dimensions (`sgAnglDim`, B-028):** two distinct resolved line handles can become
  SolidCraft's angle constraint when the saved angle matches their directions. Try both line orders
  and the reversed ray supported by SolidCraft's `flip` field. Compare angles modulo a full turn.
  Reject zero-length lines and unmatched values. The constraint value is radians and the model
  parameter uses degrees. Two public sketches recovered four dimensions and solved with no movement
  of their recorded points. A checked case with an unresolved second line remains unconverted.

- **Offset partners (B-028, F-038):** two equal unsigned endpoint distances can also describe a
  crossing line. Require the source and target to be parallel and accept only one matching source.
  Multiple matching arcs or lines remain unresolved. A nonpositive or non-finite offset is rejected.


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

### Opposing boss depths

A feature can carry two length parameters whose signed echoes point in opposite
directions. The magnitude and signed copy must agree before treating the depths
as opposing. Equal magnitudes permit a centered span. Unequal magnitudes retain
their separate distances. A single signed length cannot establish a two-sided
extrusion. Offsets vary by record layout and are checked within each record.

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

### Extrude direction and end condition

Found by comparing the records of the 11 public NIST SolidWorks 2018 parts with their own saved
solids; no outside code or documentation was used. An extrusion's `moEndSpec_c` data holds, from
its start: u16 0, u16 1, six zero bytes, a u32 direction flag at +10, two zero bytes, the u32 end
type at +16 and a u32 0 at +20. An end with a dimension has that dimension's class tag at +24,
eight zero bytes, and `ff ff 00 00 01 ff ff ff ff` (or `03` for the `01`) at +42. An end without
one has four zero bytes at +24 and `01 00` or `01 01` at +28. Every later object in a file carries
the same class tag, so both readers find it by this layout where the record list has drifted.

Flag 0 is the default side: along the sketch normal for a boss and against it for a cut. Flag 1 is
the other side. 50 of the 60 extrusions of the parts have exactly one record of this layout. The
layout with u16 0 at +2 and records with a nonzero word at +20 are not read. Where the edges of
the saved solid show the side by themselves, it agrees in all 22 extrusions and differs in none.
Those are both flag values for bosses but only flag 0 for cuts; flag 1 for a cut rests on the
rebuilt volume of one part. The recorded side is
an order for the search, not a decision: a candidate frame can have its normal the other way.

The same record supplies the end type where the record list gave none: 1 through all, 2 up to next,
4 up to a surface and 5 offset from a surface were found this way. Type 3 is left unread because
its point is not resolved here.

### The two ends of a depth

An extrusion's own depth parameter, named D1 (and D2 for a second side), holds its value 30 bytes
after its name marker and, from +61, six doubles: the two model-space points it measures between,
in metres. Files saved by 2016 or earlier lack empty texts there: versions 6000 to 9000 hold the
value at +26 and the points at +55, version 5000 at +22 and +51. The first point lies on the sketch's plane and the second on the end
face. The second can sit to one side, so only the distance along the plane's normal equals the
depth. For a mid-plane depth the plane is half way between them. All 59 extrusions of the 11 public
parts that have the record agree with a plane: 55 with one already read, though often not the first
in the list, and 4 with one that had been misread. Two extrusions have a D2 from the same point the
opposite way; both go two ways, and their end record has u16 0 at +2 instead of 1.

Planes that agree are tried first. The others stay available and the saved solid decides.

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

### Named planes and spatial sketch handles

Some feature streams lose class numbering while preserving the plane's named
record. A UTF-16 name tag followed by seven zero bytes, a 0x40 or 0xC0 flag
and a 16-bit id supplies a candidate. The name must end at that tail and be
within the reader's bounded name window. A stored orthonormal frame supplies
the placement when present. Sketch ids are excluded from the plane map. This
recovery remains subject to rebuild verification.

A named plane can have an adjacent absolute-plane origin and normal followed
by a rigid transform. Its final three transform values can be inverse-frame
translation. Both readers take the absolute origin when the adjacent record,
unit normal, orthonormal axes and inverse translation agree. Uncorroborated
records retain the previous reading.

In the checked public 3D sketches, point records carry model-space
coordinates and `sgLineHandle` references. A line is retained only when its
handle occurs at two distinct points and a segment record for that endpoint
pair marks it as non-construction. Segment and point-handle numbering can
differ. Conflicting flags, incomplete handles and other curves remain unresolved.
The writer emits the verified lines as component-space wires, and the sketch
stays partial until its other entities and path selections are decoded. Point
handle readings in one public example suggest two sets of equidistant ends.
Their segment association has not been established.
SolidCraft supports analytic 3D arcs. In a checked public sketch, three
arc-handle endpoint pairs each have a unique candidate centre with a centre-use count of
one and equal distances to both endpoints. Both adjoining straight segments
are tangent to each candidate's minor arc. Alternate centres fail the
tangency checks. The arc handles lack an explicit construction flag, and the
whole-sketch sweep references remain unverified. The saved solid's boundary
edges do not confirm these internal paths. The reader therefore leaves the
arcs unresolved.

### Feature class ownership

A named feature can carry a class tag associated with another feature type.
Both readers use the saved feature type and independently introduced classes
to correct a non-introduction record only when the intended class has a
unique type and the conflicting class has a different established owner.
Ambiguous introductions and unknown classes remain unchanged. Correcting
the class alone does not decode the operation.

### Joint construction-line relations

Some sketches number segment records and line handles differently. Both readers
infer an offset only when at least three distinct existing lines agree on one
unique offset. A missing line must have a stored construction segment at that
position, a direction relation to an existing line and a point-incidence relation
corroborated by an existing line. All candidate point readings consistent with
the existing lines must lie on the stored segment's line. Contradictory relations,
dimension references and ambiguous numbering leave the segment unresolved.

### Full-circle sweep paths

A path sketch containing one valid nonconstruction circle and no other path
curves can be written using its existing circle reference. The synthetic
SolidCraft check verifies the swept volume at several section orientations.
The existing search still selects the profile and path.

### Helical sweep records

Two independently inspected source files contain three helix records between a
circle path sketch and a section sketch. In each record the uniquely named D3,
D4 and D5 values satisfy height = pitch × turns. The reader requires finite,
positive values, a consistent height, one nonconstruction circle and an
unambiguous record in the sketch interval. Incomplete records remain unresolved.

The writer uses the selected path plane and circle centre to place a coil with
the recorded section. The rebuild search tries both axial directions and both
hands. The ordinary full-shape gate remains in force. An open reference cannot
match a solid coil, so the helical search stops when the reference has no volume.
Synthetic triangular sections have been checked against independently specified
SolidCraft coils. A full real-source helical match remains unverified.

### Two-instance curve-pattern evidence

Some no-spacing, two-instance records contain a length, model-space start
and unit tangent. Three checked records match a unique decoded straight
sketch line. The resulting translations agree with reference geometry in the
bounded checks. The seed associations and full rebuilt solids remain
unverified, so this layout is still pending.

### Variable-fillet record evidence

Some variable-fillet records list an own face id followed by the two selected
face references for each edge. The readers retain complete ordered pairs of
named radius controls and model-space points when the face ids, counts and
names agree. A rolling-ball centre interpretation has been explored, but the
available source and truncated-prefix checks do not establish it. The point
interpretation, orientation and association with rebuilt edges require
verification. The checked interior radii also differ from a linear
two-point transition, and the source transition law remains unverified.
The variable fillet remains pending.

### Body move record candidates

A rotation and translation can be preceded by a frame with a final coordinate
of exactly 1.0. Both readers continue searching for a finite transform after
such a candidate. A sole candidate is retained because a genuine translation can
also end at one metre. Non-finite candidates are skipped. The checked corpus's
previously decoded transforms remain unchanged. Selection counts and face
references in body Move/Copy records have unresolved layouts and remain advisory.

### Separate pieces in one solid region

A solid region's shells are normally its outside and its hollows. Parts made by importing a board's
components can keep separate pieces, such as a connector's pins, as shells of one solid region. Each
piece then has a void region of its own on its far side, just as a hollow does, so the regions do not
tell them apart. The loops do: they run anticlockwise seen from outside the material, so the volume
they enclose is positive for a piece and negative for a hollow.

Found by comparing files. In 18 of 235 private parts a solid region has more than one shell. In 17 of
them every shell encloses a positive volume, and in one, a seal with a hollow, the second is negative.

### Standalone imported bodies

An older file can store its sole imported body in an unnamed partition. The
reader can use that partition for a single import with no modeling operations
elsewhere in the tree. A partition of a part with later operations contains the
finished solid, so it cannot supply the imported body's original geometry.
Named local bodies remain the source for imports followed by modeling operations.

### Sketch relation and hole placement candidates

Curve-handle numbering can drift within a sketch. The relation writer checks shifted
readings against the saved geometric relation and ranks them using support from the
other unresolved groups. Ambiguous readings remain unwritten. Python and Rust use
the same shift window and tie ordering.

Some hole placement sketches contain several flagged points and an additional
origin. The rebuild search tries the recorded non-origin points as a candidate when
multiple placements and higher point flags are present. The origin and earlier
candidate sets remain available to the search. The reference geometry gate decides
whether a candidate is accepted.

Two more facts were read from the 57 Hole Wizard records of the 11 public NIST
SolidWorks 2018 parts, checked against the hole walls tagged in each saved solid:

- **A placement sketch's own plane reference is its last.** Outside points and lines
  the sketch is dimensioned to can bring plane references of their own, written
  earlier among its records. In the eight placement sketches holding more than one,
  only the last put the points on the hole axes. Only the sketch right after a hole
  is read this way; other sketches keep the first reference.
- **Point kind and state.** The u16 after a point record's y coordinate is its kind,
  and the byte 37 after the record's `FF FF 1F 00` marker is its state. Points of kind
  1 and state 4 are the ones holes are drilled at. Over 48 placement sketches in eight
  parts, 205 of 206 such points lie on a wall of their own hole; the other lies on the
  axis of a larger bore. Kind 0 is a curve's end; the meanings of the other kinds, and
  of state 5, are not known. The rebuild search tries these points first and keeps the
  earlier candidates.

A plane reference can record a sketch's plane as a rotation and a translation. In four
extrude and revolve sketches of two of those parts the translation is not zero, and saved
faces lie on the plane only when the translation is taken along the plane's axes. Where
the points tell the two apart, in three of the four, they fit the rotation's columns as
axes and never its rows. A point `p` then has sketch coordinates `p R + t`, with `p` a
row. No public hole sketch has such a reference, so for holes this is inferred from the
other sketches. It is tried first only for a hole's placement sketch.

The cosmetic thread of a tapped hole carries the hole's named sizes too, so those sizes
do not tell a thread's record from a hole's. KeyWords does.

### Inherited edges and sketch-frame searches

A cut can name an edge through its own end and side even when the rebuilt edge
lies on an earlier feature's side. When several recorded edges collapse onto
the same rebuilt edge, the search checks the cut end, the earlier side and
contacts with the recorded edges' vertices. It tries a bounded set of inherited
edges and retains the ordinary candidates. The complete geometry check
decides whether the selection is correct.

A cut that leaves the prefix unchanged is rejected. When an extrude's class and
name suggest different operations, the search tries a few changes to the latest
sketch frames first, followed by the usual frame and the remaining individual,
paired and Cartesian combinations. Arc-centre alternatives remain available.
The final volume, area, box and geometry checks still apply.

### Divided profiles and planar drafts

For a straight-line sketch with internal dividing chords, the connected segment
graph can identify a single exterior boundary. Crossings, overlapping segments,
disconnected graphs and non-line curves exclude this candidate. The ordinary
profile remains available and the full rebuild is checked.

Some draft records name one end and side faces of an earlier extrude. The end
can name a different earlier extrude. The reader checks the face wrappers and
distinct side identifiers. The search considers a bounded number of perpendicular
planar face selections on the rebuilt prefix, using each possible end and pull
direction. When a named blind end has been consumed, its plane is calculated
from the rebuilt sketch and depth. The ends of the side's own blind extrude are
also tried for a mixed-source selection. In this older reading, curved faces and
selections spanning multiple side sources remain unresolved. The mixed-source example has a matching
draft plane candidate, with the complete rebuild still under investigation.

### Neutral-plane draft records

Checked on the 11 drafts in three public NIST SolidWorks 2018 parts. Between the
neutral face's wrapper and the first drafted face's wrapper is a plane block: four
doubles (-1, 1, 1, -1), the neutral plane's origin and its unit normal in model
space (metres). From the block's start, +138 is a u32 that is 0 or 1, +143 a u32
that is 3 in all 11, +149 a u32 that is 1, and +153 a u16 count of drafted faces.
After the last wrapper come 16 zero bytes, the count again as a u32, and one model
space point on each drafted face, in the wrappers' order. Each wrapper's first
reference names the feature its face came from.

With the word at +138 zero, a drafted face's outward normal leans towards the
neutral normal by the angle; with one, away from it. Six drafts whose drafted
planes could be found in the saved solid established this. Cones of the matching
half angle agree for two more, which were not used to find it. The other three were
not confirmed independently. The saved solid was used only to check this reading;
the converter takes no draft geometry from it.

The reader requires the value 3, both counts and the wrappers to agree, and exactly
one point list. Anything else falls back to the earlier selection reading. Points can
lie on a later mirror's copy of the face's plane, so a missed single pick is retried
on the source feature's faces in that plane.

### Rib records

Found by comparing records with each other and with the saved solids of the 11 public NIST
SolidWorks 2018 parts, one of which has a rib. It was then checked against the saved solids of 13
other parts with 30 ribs; no outside code or documentation was used.

- A rib uses the sketch just before it, as an extrude does. That was right for every rib that could
  be checked. In the public part the record also holds that sketch's id as a u32 163 bytes after the
  end of its name; in other files it is at no steady place.
- Its thickness is the dimension parameter D1.
- After a length parameter's value come six doubles: the dimension's two ends in model space
  (metres). They start 31 bytes from the start of the value, or 29 in files saved by 2016 or earlier,
  which lack an empty text before the value. The reader takes the place where the ends are exactly
  the value apart. For 55 of the 60 extrusions of the NIST parts with a D1, the distance between them
  equals the depth. The other five are in one part, whose ends lean slightly off the normal.
- On a rib the two ends are on the wall's two faces, so they say how it lies: midway on the sketch
  plane, all on one side of it, or in the plane midway on or beside a line of the contour. In most
  the point midway lies on the contour, which also tells apart frames that differ by a half turn. In
  one file the ends were on the other side of the sketch from the solid's wall, so other planes and
  sides stay as options for the rebuild.

- **A rib that holds its own sketch:** where a second feature uses a sketch, a copy of it (`Name<n>`)
  can be written inside that feature's record. On a rib it starts 24 bytes after the end of the rib's
  name, where other ribs refer to a sketch written before, and the rest of the rib's data, with its D1,
  follows the copy. The copy holds all the sketch's curves. The ones used are in its selections: u32 1,
  `FF FF FF FF`, the ids of the curve's two end points as u32s, u32 1, u32 5, then a text. Found in one
  public design, whose first rib selects three of four lines and whose second selects the fourth; there
  the ends of the second rib's thickness lie either side of that line's middle.

- **A rib of separate lines:** its sketch, or the lines its sketch's selections name, are lines of
  which no two meet, and there is one wall on each. Its one thickness has its two ends either side of
  one of the lines. Seen in two ribs of one design; the saved solid has the wall read for the middle
  line. Written as one wall per line.

Not found in the record: which way the wall fills and whether its ends run on to the body. The
rebuild tries both of each. A rib with any dimension besides D1 is left unread. The saved solids were
used only to check this reading.

### Older dimension references

Some older dimension records have two contiguous eight-byte references followed
by a ten-byte flag trailer. The reader checks the trailer and corroborates the
point records with the saved measure. A line handle also requires a unique
parallel-line or point-to-line match. The checked public examples recovered 33
point dimensions and 14 line dimensions without losing a previously delivered
dimension. A circle dimension without a resolved handle can use a unique emitted
circle or arc with the matching radius or diameter. Coincident copies count as
one geometry, and distinct matching centres remain ambiguous.

### Surface ends and conflicting extrude classes

Some surface-end records name a face through `moSingleFaceRef_w` and
`moFaceRef_c`. The remaining face identifiers vary across layouts. For explicit
surface and offset ends, the rebuild also tries a bounded set of analytic curved
faces of the body built so far. Offset candidates use the recorded distance in
both directions. A full geometry comparison is required before accepting a result.
The original face identifier still needs to be resolved across layouts.

In a small set of independently inspected records, a surface end named either
a plane or a single face. An offset end named a plane after intervening records.
The reader scans within the feature's end specification, so the distance to the
reference alone does not establish a failure. The observed surface-end subtype
words differed across the two layouts. Their meaning remains unconfirmed.
Through-all controls had no surface reference in the inspected excerpts.

An extrude's stored class and feature name can suggest different operations.
When both are present, the search tries the operation suggested by the name first
and retains the class operation as a fallback. The recorded sketch and depth are
unchanged. The final solid must pass the usual comparison.

### End-face references with earlier class numbers

In some fillet records, one declared end-face class and one undeclared
class both carry the end value `1` and a zero trailing word. The undeclared
class is accepted as an end-face reference when all its occurrences match
signatures of the declared end-face class in the same selection. A class
with a different value or trailing word remains unclassified by this rule.
Class numbers are local to the stream and are never used as fixed identifiers.

### Coplanar pad sides

When joined pads share a side plane, a rebuilt body's edge can retain the
earlier pad's side name. The selection search also considers the later pad's
straight sketch segments where the rebuilt face is planar and coplanar with
the swept segment. The edge midpoint must lie within the segment's bounded
extrusion. Only curves in the selected profile are considered. The ordinary
assignments remain available, and the completed solid must pass the usual
geometry checks. Thin, unbounded and curved sweeps remain unresolved by this
rule.

### Planar Move Face selections

An offset Move Face can contain a sequence of face wrappers. The first face
reference in each wrapper names a face on an earlier extrusion. The remaining
references describe neighbouring faces. The reader retains the source feature
and distinct face number for each wrapper. Unsupported sources and incomplete
wrappers remain unresolved.

The rebuild search considers planar faces on the independently rebuilt prefix,
grouped by their recorded source and face kind. Face and sketch-curve numbers
only order the bounded candidates. Both offset directions are checked, and the
finished solid must pass the normal geometry and dimension checks.

Some checked layouts also contain a direction specification and a line
reference before the face wrappers. The line payload begins with a wrapper-shaped
record of its own. Its reference belongs to the direction and is excluded from
the selected faces. The same layouts name only one distance,
so the number of dimensions alone cannot distinguish translation from offset.
The reader recognizes the direction and line classes by name or their local
class tags. The line's direction is still unresolved. The search tries axes
parallel to selected plane normals when every selected plane is parallel or
perpendicular to that axis. Perpendicular planes stay in place, and opposing
normals or oblique planes are left unresolved for that candidate. The checked
prefix can include the reference's displaced planes. Curved faces and general
Move Face operations need further independent evidence and full-solid verification.

Prefix evaluation omits later sketches. Those sketches are retained in pending
designs for dimension reporting, but their solver results can prevent evaluation
of an earlier solid.

### Face frames with a different stored axis order

Some face-plane records contain an orthonormal set of stored axes whose first
axis is oblique to the face normal. Using that axis directly produces a
non-orthonormal sketch frame, and a parallel axis makes the second direction
degenerate. In these records the readers project the stored directions onto
the face, discard projections too close to the normal, and retain both signs
as candidates. The original frame order remains in use when the first axis
is already in the face. The rebuilt solid determines which candidate fits.

A projected frame can restore a nearly degenerate sketch direction. The
rebuilt prefix and full solid remain the checks for the resulting placement.

### Corroborated face frames

A complete face-plane record can store its rotation in columns and its
translation in the inverse frame. The readers prefer this frame only when the
axes are orthonormal and right-handed, the third axis agrees with the recorded
normal, and the translation agrees with the negative projection of the origin
onto each axis. Earlier candidate frames remain available.

### Joined-pad caps

A joined pad can leave an earlier cap name on a rebuilt face. The fillet
search considers a later cap only for a single convex straight-line profile
with zero start offset. The face must be coplanar, and the rebuilt edge must
be straight and contained within the cap. The final solid still requires the
normal geometry comparison.

### Undimensioned cuts and attached sketch lines

Some cut records contain a saved length even though their KeyWords extrusion
element has no dimensions and closes immediately. The readers treat that
combination as a through cut when there is no alternate operation. A cut with a
named depth dimension retains that dimension, and a boss retains its saved depth.
The rebuilt solid still has to pass the normal checks.

In a sheet model, a plain cut can carry a thin-offset surface record that refers
to the sheet thickness. The readers use the preceding sheet rule, base or
conversion to distinguish this from a thin extrusion. Outside a sheet model,
the record still requires a readable wall thickness.

An attached dimension can name a line whose endpoints already form a sketch
edge. The Python reader reuses that edge in either direction and retains its
construction status. When recovering two missing line references, the readers
check each proposed pair against the saved distances that involve either member.
Independent pairs are evaluated separately. Missing or contradictory references
remain unresolved.

### Relations no longer in force

A relation's head is a u32 kind, u16 2, a u16 that is 0 or 1, 2 or 4 zero bytes and `FE FF 00 00`. With 1 the
relation is no longer in force. Of 5447 heads in a sixth of the local parts 1603 have it. No line there is both
horizontal and vertical by two relations with 0, but nine are with one of each. Of the horizontal and vertical ones
whose line was read, 57 of 149 with 1 hold wrongly, against 21 of 1046 with 0. Such a head still ends the relation
before it, whose list of handles ran on into it.

### Point handles in raw record order

Some point handles index the raw point records, including gaps. A fallback can
use this order after the ordinary point and curve searches fail. The sketch
must contain at least three distinct point pairs and two distinct saved
measures, and every applicable pair must agree with its saved measure. Earlier
resolutions remain unchanged. A pair whose points are both arc endpoints is
left unresolved because the target solver can select a different arc branch.
Coincident point records are treated as the same endpoint for this check.

### Earlier states of a dimension

In files saved by SolidWorks 2018 a sketch holds a run of parameter records under one name (`D1`): a
class number, 4 zero bytes, 4 bytes more, the name, 12 bytes of flags and `FF`, the value, then two
12-byte handles (class number, u16 number, `FF FF FF FF`, 4 zero bytes). The records are the states
the dimension went through, from the points first picked to the current one, which is last. A handle's
number is the place of the point, or of the line, in the sketch's lists of point and curve records.
Tested on eleven public files without using the class numbers: in the classes with most records every
last one measures exactly its value (49 of 49, 22 of 22, 16 of 16). Earlier states between lines
mostly do not; between two points many still do, as the points first picked lie on model edges.

The list of curve records holds one kind with a different header: where the others have eight `FF`
bytes after the version, it has `FF FF FF FF`, a u16 (4 in the ones seen) and `FF FF`. Each curve
record also holds the id of the next one, which shows where one was passed over. Left out, every
line after it was numbered one too low.

A reference (handle) in files saved by SolidWorks 2012 is 8 bytes, class number, u16 number and
`FF FF FF FF`; later files add four zero bytes. It is the same in the operands of a dimension, in relations and
in the list of curves through a point. All five older saves of the public test parts have it, and
three other public files. No file tried mixes the two. In a draft, the count of its face points follows
16 zero bytes, but 12 in those files where the last reference ends in a plain number. One later file
has 12 as well; in all of them the list ends 6 zero bytes before the end of the record.

A parameter record has `FF FF FF FF` and six zero bytes before its value (since 2015 with an empty text
field among them), and two zero bytes in files saved by 2012. Then come three zero bytes and the
parameter's own number, a u32. No file tried mixes the two; the older one was seen in five different parts.

The class number is one per kind all through a file: in thirteen saves of the public files, the
distances between two points with one number all run along one axis, or are all straight, wherever
the points tell the two apart. So where both axes measure the value, the number gives the axis.

A dimension that was deleted can leave its records. `swXmlContents/KeyWords` lists the current ones
of each sketch with the values SolidWorks shows, rounded, in the document's unit.

The last record under a name is not always the state in force: some sketches keep a later one of a dimension
that had the name for a while. The value shown tells: of 30 dimensions read with another value than shown, 29 had
a record under their name that fits it. A shown text has a degree sign for an angle and for nothing else (43 of 43
angles read otherwise surely). The unit is the one in which most shown lengths of the file fit a record.
On every fifth local part, dimensions read as a length where an angle is shown, or the reverse, went from 16 to 0,
those with neither value from 30 to 5, and unread ones from 152 to 120.

### Curves on model edges

A sketch curve on a model edge keeps its place among the curve records, but refers to the edge
(`moCompEdge_c`, by declaration or class number) where a plain curve has `00 00`. Its ends follow
the reference: the double 1.0 and eight zero bytes, u16 first end, u16 last end, u16 0, with the
double -1.0 eight bytes after the first end. The ends are places in the list of point records, as
for other curves. In files saved by 2018 a line handle of a dimension is the line's place in this
list: 89 of 113 distances between lines measure exactly right that way, against 72 by the
numbers the curves carry. Older files mostly number them otherwise (12 of 42), so the place
is used only where more of a sketch's distances fit it than not. Streams without the eight zero bytes
before a record's values leave them out here too: 1.0 is followed by the first end at once. The list can hold a line twice, once
with flag 0 (construction) and once with 1. A distance named to the first of the two in a turned
profile is a diameter: exactly twice what it measures, three of three in one file.

Circles and arcs are numbered by themselves, in the order of their own records. In 65 public files,
181 of 183 radius and diameter dimensions fit the circle at that place, against 44 for the
place in the whole list. A distance (`sgPntPntDist`) whose two handles are circles with one centre is
the gap between them, the difference of their radii; one of them can lie on a model edge, where
its record names the centre and one point on the circle. Other circles in a distance stand for their centres.

The points' own list of curves leaves some construction circles and arcs out; their curve records are read all
the same (flag 0). In every fifth local part 21 circles were missing so. A dimension or relation names one by its place
among the round curves. With them, and sizes and angles read by place, 33 more dimensions there are written and none
is lost.

### Number of copies in a sketch pattern

The number of copies (`sgCircularPattCntDim`, `sgLinearPattCntDim`) is a parameter record like a
size (`moIntegerParameter_c`), with a u32 and three zero bytes where a size has its double. The
original is counted. The sketch holds one relation of type 57 for each curve of the pattern and
each of its copies, in turn, naming the first and the copy, and one from the last copy to the first
copy. So the number is one more than the copies each curve has, and in a full circle the copies are
the first curve turned by equal steps about a point of the sketch. The number is the one KeyWords
shows in all nine listed cases of seven public files. Two of them are full circles, and fit; the
others are linear or not told, and are not written yet.

### Missing construction operands

An incidence and a direction can establish a line's geometric locus without
establishing the identity of its endpoints. In the checked cases, existing
profile or construction lines occupy the same locus. A trial that joined the
incident points changed the written relations and introduced endpoint
incidences on the new line. The isolated solids matched, but the record evidence
did not distinguish the possible line identities. A new segment needs an
independent segment or reference record to establish the mapping.

### Point-to-line and line-to-line dimension ambiguity

A numbering shift can reproduce several saved distances while selecting different
points and lines from the ones already written for those controls. A matching
value alone does not establish operand identity. A shared numbering rule needs
independent controls that agree on the actual operands as well as the measures.
The checked shifted interpretation failed that identity check, so it remains a
research candidate.

### Open sketch chains used as split tools

A checked split record wraps one sketch-profile reference in a general-curve
reference. The referenced sketch contains an open chain of straight segments.
The readers accept the complete chain only when the wrapper is unique, the
sketch has no selected region or missing curves, and all nonconstruction lines
join end to end without branches, crossings or overlaps. The writers preserve
the sketch frame and pass the ordered line IDs together to the split tool.

A synthetic SolidCraft check distinguishes the complete bent chain from a
single extended line. The full prefix of the checked source remains blocked
by an earlier sheet operation, so the source's final solid match is unverified.
Other curve types and ambiguous surface references remain open.

### Named planes and inverse reference translations

Some plane references store a translation in the inverse frame. When a named
plane independently supplies the same axes and its origin agrees with the
inverse translation, both readers prefer that origin and retain the recorded
translation as an alternative. Missing names, conflicting axes and unmatched
translations leave the original reading unchanged. In five public inputs six
first-choice sketch frames changed to the corroborated origin. Twelve isolated
SolidCraft extrusions preserved their volumes and shifted their bounds by the
expected displacement. Full-part matches were not established.

### A sketch's own transform

A sketch's record keeps the transform from the model to the sketch. Each transform is a byte that
says whether it turns, nine f64 for the rotation by rows if it does, a translation in metres and a
scale of exactly 1.0. Two layouts occur:

- one transform, then `00 00 00`;
- one transform, `00 01 00`, a second transform, then `00`.

Both end in a u32 from 2 to 4, a small negative i32 and three zero bytes. With axes as the columns
of a rotation, the first transform gives the sketch's axes and origin. What follows varies in
length, so it can lie thousands of bytes before the record's end.

The second is a half turn in the sketch's plane or no turn, never a move, and does not place the
sketch. The point an extrude measures its depth from shows it: in model
space it lies on a point of the sketch or on a circle of it. Of 164 extrudes of sketches with a half
turn there, it lies on the sketch with the first transform alone in 153, and with both combined in
49, where both fit. No extrude fits only the combination. What the second is for is not known.

Observed in 419 private parts with 2,758 sketches. 2,716 have one of the two layouts; the other 42
are mostly repeated uses of a shared sketch. In 2,638 the result equals one of the planes read
independently from plane and face references. It was not the first of them in 559.

### Joined edges and curved split faces

A merged body can retain the name of an earlier pad on a straight edge that
overlaps a later pad. Both writers test positive overlap with the bounded
planar side or convex cap. Contact at a single point is insufficient. A
synthetic joined-pad fillet matched an independently built reference in both
directions using SolidCraft shape differences.

A split can name a curved face of a rebuilt body. Both writers accept a unique
face with a finite surface point on a successfully rebuilt single body.
Multiple faces and mixed planar and curved candidates remain unresolved.
Synthetic cylindrical splits at two sizes produced the expected pieces.
The checked public prefixes did not establish a full-part match.

### Endpoint references on split edges

A rebuilt face intersection can be divided into several edges by later cuts.
The edges can share the same pair of source faces. When the source also names
the endpoint faces, both writers rank existing candidates by the incidence
of those faces at the rebuilt vertices. Closed or unread edges do not provide
distinct vertices for this check. Candidate ordering still requires the normal
shape verification.

When several source picks map to the same rebuilt edge, both writers prefer
a selection with distinct physical edges before applying endpoint scores.
Collapsed selections remain available for genuinely merged edges.

A single nonconstruction arc or circle can be searched as a split tool.
A straight pattern path can contain construction geometry alongside its sole
active line. Additional active curves and incomplete paths remain unresolved.

### Spatial line point numbering

Spatial segment endpoints can use point IDs or point-record positions.
Both readers compare each interpretation with complete line handles and
nonconstruction segment flags. The ID interpretation requires at least two
corroborating lines and a higher score. Explicit ID flags take precedence.
Where the ID interpretation has no segment evidence, the positional reading
is retained. Conflicting flags remain unresolved.

Across 20 checked public spatial windows, the emitted line count rose from
eight to eighteen with no previously emitted line lost. A SolidCraft
round trip preserved all seventeen wire IDs and fit coordinates in the
affected sketch. General spatial arcs still lack independently confirmed
centre and sweep evidence.

### 3D sketch entities, relations and dimensions

Read from public parts, by comparing records with each other. A 3D sketch keeps
its geometry in model space, in metres. Each entity starts with a 32-bit id,
`FF FF`, `1F 00` or `07 00`, and a -1.0 float at byte 13. Id `FFFFFFFF` marks a
scratch entity. A referenced model entity has non-zero bytes at 35. (In planar
sketches too: a point there with zeros at 35 is the sketch's own, such as the
place where two curves meet that a relation of kind 13 holds, though it has no
point flags either. A model vertex names an `sgExtEnt_c` object.) The body
follows a 1.0 double (and eight zero bytes in the checked layout):

- point: `0E 00`, x, y, z as doubles, a 16-bit kind (1 a sketch point, 0 a
  curve's end, others referenced geometry), a 16-bit count and that many handles
- line or arc: the positions of its two ends among the point records, a flag
  (0 is construction), then -1.0. An arc also names its centre's position
- plane: origin, x axis and y axis as nine doubles

A handle's number is the entity's position among the records of its own kind.
Points, lines, arcs and planes are counted apart. The class tags of the handles
can drift, so the kind each tag stands for is taken from the assignment that
satisfies the most recorded relations, dimensions and curve ends. A tied
assignment stays unread.

Relations of planar sketches can number both points and curves this way. Their
own geometry says when. Where no point id is missing or out of order, a point's
place and its id less one are the same number, so the points alone can't tell.
In every eighth local part 55 of 391 sketches have more relations written so,
and none has fewer. The constraints written there, dimensions apart, went from
1887 to 2143.

Relation kinds seen: 64, 65 and 50 hold a line along model X, Y and Z. 9 is
coincident, 10 concentric and 13 a point on two curves. A dimension can have
several parameter records; the last holds its current value and the last with
handles names what it measures. Relations and dimensions are kept only when the
recorded coordinates satisfy them.

Hole Wizard points are written as a planar sketch on the recorded plane that
contains all of them, since SolidCraft drills from planar sketch points. Other
3D sketches stay in model space as wires, with distances between points and to
the model's planes. Relations of free sketches, drawn arcs and splines are not
written.

A feature name can contain `/`. It is accepted when KeyWords lists that exact
name for a Hole Wizard feature.

### Untyped extrusion records

An unnumbered extrusion can lack both a direction in its name and a class
whose ownership has been established independently. The record alone cannot
distinguish a boss from a cut. Both readers leave the operation unresolved
unless the type, class or name supplies that evidence. Removing the Rust
fallback that assumed a cut restored the checked feature count to agreement
with Python. Typed and independently class-backed records remain supported.

A complete named record can still establish the identity of an untyped extrusion.
Both readers retain it as a TBD when the fixed prefix and bounded nonzero
ID agree. Later face references can use that ID. The TBD prevents a full
feature-tree match from being claimed until the operation is resolved.

### Boss or cut in the extrude's own record

After an extrude's name come 4 zero bytes and a u16: 0x0140 is a boss, 0x01CA or 0x02CA a cut. Found by
comparing the records of extrudes whose kind is known from another place in the file. A thin extrude has
0x0140 for a cut as well: so in all 8 thin cuts seen, each with a dimension D5 (the wall) in KeyWords. With
that dimension 0x0140 is left aside. In the other extrudes the u16 contradicts no type or default name. It goes before the class number, the type in the feature list and the name, because class
numbers drift in some files and names can be changed or be in any language. Any other value leaves the
kind as those give it.

### Overclaimed arc centres

A point can be a valid centre for a circle and still be assigned to too many
arcs. In checked records, a unique segment with the same endpoint IDs named a
different equidistant centre with unused recorded capacity. The corresponding
saved cylindrical faces supported that centre. Both readers use this correction
only when the segment and arc endpoint pair are unique and the recorded counts
can accommodate all proposed changes. Mixed ellipse or conic sketches remain
unchanged because their contribution to the count is not established.

An arc's endpoint pair can describe either sweep. Adjacent straight sides and
the recorded segment centre provide a preferred sweep when their directions
agree. The other sweep remains a bounded rebuild candidate, and final shape
verification is required.
### Whole-body mirrors and combines

The whole-body mirror class identifies a body target. Both searches try that
target before feature subsets and retain the other candidates. A synthetic
asymmetric solid verified the resulting mirror with two-way shape differences.

A combine record (`moCombineBodies_c`) lists its bodies 153 bytes past the end of
the feature's name, or 141 in older files: u32 1, u16 1, a u16 tag, u32 1, a u16
count, then one u16 tag per body. One reference per body follows, the main body
first: a u16 class tag, 02, six zero bytes and the body's number as two equal
u32. Near its end the record has C7 CF FF FF, a zero u32 and a version number
u32. A counter starts 12 or 16 bytes past the start of that number, or after FF FF FF FF in
newer files; then come a zero u32 and the operation, a u32: 0 adds and 1 subtracts.

In 30 records of 15 parts the operation is read in 25 (23 add, 2 subtract) and
all bodies in 27. Subtract was checked on one part, where the combine's own faces
are the floor and walls of a recess in the main body. Add rests on a combine of
pattern copies that lie apart, which have nothing in common. The number for a
common volume has not been seen, and records whose version is below 9000 keep no
counter, so in both cases the operation stays unread.

The bodies' numbers have not been matched to the bodies of the written design, so
every combine is still left out. Joining all bodies instead is not safe: one
part rebuilt that way did not match its saved solid.
### Point distances to a recorded origin axis

A point-to-line dimension can name a line with no decoded segment. Both writers
can use an explicit horizontal or vertical relation and a point-on-line relation
to an external sketch origin when every dimension on that line agrees under one
complete raw-point numbering. At least two distinct distances are required.
Conflicting relations, competing point mappings and missing records leave the
dimensions unresolved. A checked sketch retained its original points when three
additional dimensions were linked in SolidCraft. Its full part remains incomplete.

### Pattern directions from source sketches

When a pattern has explicit source features and no decoded path, both searches
can try the axes of their shared orthonormal sketch frame after the existing world
axes. Missing or conflicting source frames leave the previous search unchanged.
A synthetic oblique pattern was compared with independently placed cuts in
SolidCraft. The public inputs have not established a new full-part match.

### Reciprocal arc centres and straight-line regions

Some arc handles select each other's centres while the segment records identify
the opposite pairing. Both readers require unique endpoint-pair records, valid
equal endpoint radii and a reciprocal exchange between counted centres. The
existing sweep candidates remain available. Both readers rank candidate centres
using radius lines and tangencies to adjacent arcs before applying the same tie
breaks. A full shape comparison is required before a rebuilt solid is delivered.

For straight sketches with recorded endpoints on other lines, the writers can
enumerate a bounded set of single-boundary region unions. The original lines
remain as construction geometry for dimension references. Split segments reuse
recorded points and retain point-on-line constraints. Overlaps, unrecorded
crossings, disconnected graphs and mixed curves are excluded. The selected
region and later feature choices still require a full shape match.

### Orthogonal circle-centre dimensions

Two distinct saved point distances can corroborate raw point numbering when
they share one of three actual circle centres and their measured directions
are perpendicular. Each saved value must agree with the corresponding points.
Other two-pair arrangements remain subject to the existing recovery rules.

### Point-line attachment records

When a point-line dimension names an unread projected line, both readers can
recover it from the dimension's stored attachment. The raw point record must
identify an anchor, the saved distance must agree with exactly one attachment,
and alternative point numberings must not explain the same distance with a
different point. The recovered line uses the stored endpoints. Existing line
indices and construction status are preserved. Missing or ambiguous records
leave the dimension unresolved.

### Crossing contour ordering

A crossing disk may be tried before the other sketch regions when the
reference edges support its position and radius. A closed rim requires
coincident endpoints, an antipodal midpoint in the sketch-normal plane,
and a recorded length matching the circumference. The edge interface does
not identify the curve type, so this evidence only orders existing
alternatives. Ambiguous contours remain unordered and the complete solid
still has to pass the shape comparison.
- **Hole Wizard slots:** in a hole's own data, two empty strings are followed by a u32 and a double.
  The u32 is 1 for a slot, the double its length in metres; for a round hole it is 0 and the double
  a default 0.01. In 121 holes with this record, the 4 with a 1 were the 4 slots. Among the numbers
  after it is the distance between the end centres. It is the length less the hole's diameter in the
  samples, so the length is end to end. The slot is centred on each placed point, along the sketch
  entity centred there. In one part the end walls of the saved solid lie exactly there; in the other
  three, saves of one design, the solid has no such walls, so they confirm nothing.
- **A hole's profile sketch:** the plane read from a face for the second sketch after a hole has its
  origin where the first hole starts and its y axis along that hole, into the material. Checked on
  25 holes placed by a 3D sketch or with no placement sketch read: all 25 lay on a wall of the hole's
  size in the saved solid. Of several planes read, the one after the sketch's records comes first,
  then the one of the feature using it.
- **Holes on a curved face:** the drilled points of the 3D placement sketch are its points of kind 1
  with an id of their own; in 6 such holes of 5 parts all 80 lie on a hole's axis in the saved solid.
  Other points there belong to referenced round edges. Each of those has a numbered entry: u32 index,
  u32 0, u32 7000, and 36 bytes past the index the point (3 doubles, metres) and a unit axis (3
  doubles). This is the referenced geometry's axis, not the hole's: 34 drilled points lie on such an
  axis and share it exactly, but 2 share it only to within 0.01 degrees and 44 have none. So it can
  suggest a hole's axis and does not record it. Not used yet; these holes are left out.
- **What a mirror or pattern copies:** the object numbers in its list are aligned with the features
  using every feature tag, since `tag & 0x7FFF` is its class's number and the object that brought
  the class in has the next one. An extrude's class can be corrected from KeyWords, so the tag may
  belong to either extrude class; the numbering decides. Checked on public parts: hole patterns'
  copies against the size and place of the holes in the part's own solid.
- **A pattern's values and way:** its own dimensions `D1`, `D3`, `D2`, `D4` (linear: count and
  spacing of each direction) and `D1`, `D2` (circular: count and angle) hold exact values. After
  each spacing comes the frame the dimension is drawn in: `01 00`, a u8 saying whether a rotation
  follows, 9 doubles by rows, a translation t in metres, the scale 1, `00 00 00 01`. A point of the
  frame is at R(q - t); its x axis runs from the feature copied to its first copy, with its sign,
  and its origin is that feature. For an angle the frame's z axis and origin are the axis of the
  pattern (which way round it is not settled: one public example). The edge or axis named is stored after `C7 CF FF FF`
  twice, four zero bytes, the code 7000 and 16 bytes: length, point, direction. Found by comparing
  the frames with the hole positions of public parts.

### Sketch spline curves

A spline's curve record has its order and the class of its point list where an arc's has its centre. The
list (`modifSplineList_c`, by name or by number) is a u16 count and one 12-byte reference per point: a
class, the u16 place of the point among the sketch's points, FFFFFFFF and 0.

- **The curve itself:** 86 bytes after the list, a u32 count of knots, the knots as doubles, a u32 count of
  poles and x, y, z of each in the sketch, in metres. The number of knots less the poles is the order.
- **Check:** the ends of the curve are the list's first and last points to 1e-9 m, and every z is 0.
- **Closed curves:** the knots run past both ends, and the curve is the part between the knots at the
  degree and at the pole count.

### Extrude draft angles

`swXmlContents/KeyWords` lists an extrude's draft in degrees as D3, and its second direction's as D4. The
extrude's `moAngleParameter_c` has the exact value in radians. Whether the walls lean in or out is not
found in the record: no flag is known, and the rebuild tries inwards first.

### Picked sketch regions

An extrude of part of a sketch records what was picked between the sketch's record and its own:
class `moContourChooser_c`, a u16 count of regions, and one `moOneContour_c` per region: a u16 count
of edges, then an edge reference (`moEdgeRef_c`) for each edge round the region.

- **An edge reference:** class, u32 1 to 3, u32 0 or 1, u32 4 or 5, a u8, a u8 up to 7, 6 zero bytes,
  16 bytes, and `00 00` or a vertex that ends `02 00*11`. Then four references: the region's face, the
  curve before, the curve after and the edge's own curve. Each is a class, `00 00`, class `moFR_c`, and
  ends u32 sketch id, u32 stamp and, for a curve, u32 segment number and 4 zero bytes. The first is
  written out in full.
- **Segment number:** the u32 before a curve record's own id in the sketch.
- **Side:** the class of the edge's own reference. Going along the curve as its record does,
  `moSegmLeftTrimEdgeIdRep_c` has the region on the right and `moSegmRightTrimEdgeIdRep_c` on the left.
  An arc or circle with the i32 sense -1 is drawn clockwise, which turns the side round. The sense also
  says which of its two ways an arc runs.
- **Neighbours:** a missing one is 0. An outline can be written with its holes as one run; its edges
  then lack a neighbour on one side at least. A loop that others touch is written in pieces there, and a
  piece can have the loop itself on both sides.
- **The way to a hole and back:** it is an edge that lacks the curve before it, has the curve it leaves
  after it and the curve it comes to as its own. It is written twice, once each way. The curve it leaves is
  in two pieces, the first without a curve after it and the second without one before it; where it leaves from
  where two curves meet, the first piece is of one and the second of the other. Without these edges, and
  with the pieces joined, each loop closes by its own neighbours. Found in 7 regions of 5 private parts,
  all of which close so, and none with an edge left over.
- **A last piece left out:** a loop of 51 edges lacks its last one: the first edge names a curve before it, and the
  last edge none after it (seen in one private part, whose solid has that curve). In others the last
  edge names it too. Where the two name different curves (one loop of 49 edges) it is not read.
- **A region's box:** after its edges, 4 to 16 bytes, `01 00`, a class, u32 1 and four f64: the
  centre of the region's box in model space and the length of its diagonal. A side with no curve
  record is drawn where the other sides and the box leave one place for it: a straight side closing
  a chain, the other sides of a rectangle, or a circle that is the whole region.
  In 419 private parts the distance is 4, 6, 8, 14 or 16 bytes (24, 38, 1,111, 20 and 1,286 regions). The box
  is that of the region's outer outline. Some boxes are of a size the sketch had before it was edited:
  of the regions whose curves are all on record, 1,150 have the box of their outline (in 89 parts) and
  266 another one (in 53), such as one whose centre is at 40 mm where the circle's is now at 44. So
  a box that fits a reading supports it, and one that fits none rules nothing out.
- **A number no record has:** an edge of the body in the sketch's plane, or a curve deleted and drawn
  again since, which has a new number. Of the second kind, one cut names 30 such numbers and the curves
  of its sketch close its regions in one way only.
  The side classes hold for such a number too, along a direction the sketch does not give. Found on a
  boss on all five regions of two crossing circles and two lines tangent to them, one circle being a
  model edge: of its two directions, one puts a region outside both circles, and with the other the
  five regions add up to the saved volume.
- **A sketch used twice:** its second reading has the same curves with few of their records, so fewer of
  them are marked construction.
- **A copy of a sketch:** a second feature that uses a sketch gets an empty copy of it, `Sketch1<2>`. Its id
  is the feature's and one (121 of 136 copies in 44 parts follow an extrusion so), its record comes after
  the feature's, and the regions picked for the feature are in the copy's record, by the first sketch's
  curves.
- **The sketch's own list:** the sketch keeps a list of its regions in the same layout, each with a
  u32 from 100000 where the choice has its class and count. It is not a choice.
- **Outlines picked whole:** these follow the regions: class, a u16 count, that many u32 segment
  numbers, `01 00`, u32 place in the list, u32 1, 12 bytes of FF. An outline is named by one of its
  curves or by all of them. One whose curves are all gone picks nothing.

Found by comparing files. In 457 parts, 199 extrudes of 96 parts pick regions; 82 of them are read, and
69 of those differ from what the whole sketch would give. In 81 a region has a curve that is not found
among the sketch's records, often because the number is of no curve record there. In one public sketch
the missing one belongs to an edge from outside it. Outlines picked whole are in 122 extrudes of 73
parts; in 85 of these extrudes one is named by several curves.
Checked against saved solids: two public parts take their right shape with the regions read and not without. In
one of them four circles are picked as regions and two by a curve, and the solid has all six holes.
In a third the three regions add up to the saved volume, but SolidCraft fills two holes that a line
crosses, so it is not rebuilt.

### Sketch lettering

A confirmed `sgTextHandle` precedes a `moDimText_c` record with counted UTF-16 words,
three doubles for the displayed position and a layout discriminator. In mode 1
a declaration of or a reference to `utCharFormat_c` precedes a counted UTF-16 font
name and the format block. A positive double at the start of that block is the
height in metres. Negative values were observed with a following integer hint.
The hint's units and the other format fields are unresolved. The format block ends 100 bytes after the
height, 104 in some older files, and a class tag of 0x7fff before the contour
table adds four bytes. In mode 3 there is a short numeric block (a zero 16-bit
word, a 32-bit 0 or 2 and four doubles) in place of the inline font information.

Both layouts contain a contour table. It stores a contour count, segments per
contour, the kind and point count of each segment, then planar triples of
doubles. Kind 1 stores two points and kind 2 stores intermediate samples.
Adjacent segments share endpoints, including closure. Multiple public files
contain these tables, and two saves of one public part have identical contour
tables despite different font names.

A second table can follow the contours: two 32-bit flags (0 or 1), a character
count, one triple per character giving its place in the sketch, and the number
of contours each character owns. A character's contours are stored relative to
its place, already turned to follow it. Without this table they are relative to
the display position. With these rules every endpoint lies on a vertex of the
saved solid (within 1e-7 mm) in eleven checked files.

A sketch can hold several texts. Lettering that a cut or boss takes is placed
only when all its endpoints are saved vertices on one of the sketch's possible
planes. Lettering that no solid feature takes, or that only a wrap takes, is
placed on the sketch's chosen plane from its record. The saved samples are joined
by the cubic with chord-length parameters and zero curvature at both ends: in
checked cuts the saved solid's spline edges are exactly that curve (the Python
reader still joins them by straight lines). Text on a path remains open.

### Wrap

`moEmboss_c` holds the wrap's thickness: after a run of more than 36 zero bytes
come a 16-bit class number, a 32-bit 1, the thickness as a double in metres, a
32-bit 0 or 1 (its meaning is open), a 32-bit 0, a 16-bit tag and zeros.
Fourteen public and private files contain the record. The converter does not use
it: the face is not decoded, and SolidCraft's emboss walls run parallel where
the saved solids' run toward the wrapped face's axis.

### Display states

`ThirdPtyStore/VisualStates` names the features that have a state of their own. Each record is:
class `moCompFeature_c` (its declaration, then its class number with the top bit set), a class
number, 43 zero bytes, 16 bytes of FF, 8 zero bytes, u32 feature id, u32 stamp, u32 number of
display states. Per display state follow u32 its number from 1, u32 2, the visual properties
object and the visual state object, each an object number or a new object written out.
Records of faces and bodies have the same start under another class number.

`visStateVisualStateAttribute_c` is five u32: 1, a value, 6, 1, 0. The value is 1 for shown and 0
for hidden. Found by comparing files: in 11 public files saved by 2018 each has exactly one object
of either value, no solid feature names the 0 in all states, and most reference planes do. In two
of them a sketch used by no feature names the 1 for the first state, and the saved preview draws
it: a rectangle with its corner points, and an arc with two arrowheads. A cross in the second
file, and two sketches in a third, name the 0 throughout and are not in the previews.
Which display state is active is not decoded.

### A circle stored twice

A curve record's segment number is also the number of the face the curve made, 0 for none. In one local part a
circle of a cut's sketch has two whole-circle records, both numbered 0, and the saved solid has no hole there;
the other circles of the sketch each have one numbered record and a hole. One case only, so the reading is not
changed: the rebuild tries the profile without the circle and checks it against the solid.

### Where an extrusion's end points lie

Read from private parts only, 10 of them with an extrusion up to a sketch point. The `moEndSpec_c`
data holds 1 at +2 (u16) for one direction and 0 for two; +16 and +20 are the two directions' end
types, 3 being up to a point. Each named point that follows is:

    +0   u32 the sketch's feature id
    +4   four bytes, not read
    +8   u16 the handle's class tag, then a u16
    +12  ff ff ff ff 00 00 00 00
    +20  u32 the point's id, u32 1, u32 0
    +84  three doubles, the point in the model's own space, in metres (+72 in two of the parts)

Evidence: in the 7 parts that run two ways the two points lie at equal heights on opposite sides of
the sketch's plane, and in one of them the sum is its solid's 0.45 mm thickness. That part rebuilds
from its features with these depths. In two parts a second point follows `moFromEndSpec_c`, which
fits an extrusion that starts at a point; that is not read.

### Which solid is which configuration's

- The `N` of a part's `Contents/Config-N-*` streams is the id the part's own configuration list gives:
  `<Configuration id="N" Name="...">` in `swXmlContents/KeyWords`, and `swID` of `<swConfiguration swName="...">`
  in `swXmlContents/Features`. The two agreed in every one of 4,276 local parts that have both or either.
  Stream numbers that the list doesn't name appeared in 2.
- The assembly tree's `swConfigurationId` is **not** reliably that number. It is what the configuration had when the
  assembly was saved. In one assembly, five sizes of a library screw had ids that the part file now gives other
  sizes, while the configuration names still matched. So the configuration is looked up by name in the part.
- A `<swModel>` of the tree has `swBoundingBox`: two corners, in metres, in the part's own coordinates, for that
  configuration. It matched or enclosed the solid for most of about 930 placed part files. It is rough: it can be
  larger than the solid (sketches), or from an older state of the part, so it is used to check a solid, not to pick one,
  and only where the part file has several configurations.
