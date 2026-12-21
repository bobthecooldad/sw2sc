# Investigation: a pre-2015 sketch profile lost in CTC 04

Date: 2026-12-13
Scope: investigation and a conservative local reader fix for a SolidWorks 2012 NIST CTC sample.
No SolidCraft code changed. The change has not been regression-tested yet.

## Finding

This was a converter-side blocker before SolidCraft could evaluate the affected feature. The
feature reader emitted only one line for `Sketch7`, which left the profile open. The released
SolidCraft 0.63.0 CLI reports that the next boss cannot build because the sketch has two loose
ends. That message describes the design the converter supplied; there is no evidence here of a
SolidCraft kernel rejection of a valid closed profile.

The sketch stream contains enough record data to describe an eight-edge closed profile. Its
point and curve records are not a simple list of one current outline: the same sketch contains
many auxiliary, repeated or degenerate curves. Treating every curve record as active geometry
would be wrong. The useful distinction in this specimen is the curve-record flag: the eight
located records with flag 1 form the closed outline, while most other records have flag 0 and
some of those collapse to zero length when their point positions are resolved.

## Evidence

- The decoded history is complete and has no TBD features or sketch problems. `Boss-Extrude2`
  uses `Sketch7`.
- The current reader returns one curve for `Sketch7`: line handle id 52, joining point ids
  105 and 106. The sketch has no `moSketchRegion_c` curves and no chain points.
- `_entities` finds 16 point records and 60 curve records in the sketch.
- Eight records with flag 1 resolve to located point pairs:
  `105–106`, `107–105`, `108–107`, `109–108`, `110–109`, `111–110`, `112–111`, and `106–112`.
  These join end-to-end and close. The points span x = −195 to 195 mm and y = 55 to 725 mm.
- The remaining records include repeated earlier outlines and zero-length edges (for example,
  point ids 165 and 164 both resolve to (175, 530) mm). A wholesale replacement from all 60
  records would encounter these and fail validation or duplicate geometry.
- The handle reader associates its one line with handle curve id 52; the contour records use
  ids 61–68. Thus the incomplete result is not merely a missing endpoint on that one handle:
  the active contour is in a distinct curve-record population.
- The existing `_curves_from_records` fallback is not attempted when any curve was read and no
  recognized curve problem was recorded. That guard applied here, so the record-backed contour
  was never considered.
- Python feature-check on the five local NIST CTC 2012 parts with SolidCraft CLI 0.63.0:
  four fully decoded trees rebuild without a match, and CTC 02 remains reader-blocked on a 3D
  sketch. CTC 04 prefix triage reaches `Cut-Extrude1` then stops at `Boss-Extrude2` because
  `Sketch7` has loose ends. Full checks are slow (about 308–320 seconds per part in this run).
- The CLI reported that it is the installed 0.63.0 release while the local SolidCraft checkout
  is 0.62.0. The result is intentionally interpreted against the released CLI, the project's
  user-facing reference; no checkout build was used for this conclusion.

## Likely missing generic behavior

The reader currently treats point-handle curves as sufficient if they produce at least one
curve without a reported error. This specimen shows that a sketch can contain a partial handle
reading alongside a separate, closed contour in its curve records. For this old-file layout,
curve recovery likely needs to consider record-backed contours even when handle reading is
nonempty, then accept only a coherent, fully located contour set. Candidate evidence includes
closed endpoint connectivity, nonzero edge lengths, record flags, and consistency of the curve
record point positions. It should preserve independent construction geometry and avoid mixing
the repeated flag-0 records into the active profile.

This is still a hypothesis for further corpus validation, not a settled format rule. A
conservative local change now checks this path in Python and Rust: it considers flag-1 records
only when handle geometry is not already a closed contour; requires all candidate records to be
located, non-degenerate and to form closed components; refuses replacement if existing normal
geometry would be lost; preserves construction geometry; and keeps record ids in the separate
`srec_of` namespace. This is intended to avoid mixing the repeated flag-0 records into a profile.
The change has not yet been run against CTC04 or regression samples, so successful conversion is
not claimed. The eight edge ids 61–68 and point ids above are evidence for this specimen only;
they are not hard-coded.

## Comparison across the local CTC 2012 set

For the `Boss-Extrude2` profile where present:

| Public sample | Profile | Handle-decoded curves | Located curve records | Flag-1 records |
|---|---|---:|---:|---:|
| CTC 01 | Sketch2 | 6 | 7 | 6 |
| CTC 03 | Sketch2 | 16 | 16 | 16 |
| CTC 04 | Sketch7 | 1 | 60 | 8 |
| CTC 05 | Sketch2 | 1 | 1 | 1 |

CTC 04 is an outlier: the small comparison suggests flag-1 records may identify normal profile
curves in these layouts, but does not prove a generic rule. CTC 02 has no `Boss-Extrude2` in
the decoded tree and is not comparable in this table.

## Next investigation

1. Run CTC04 through the Python and Rust paths on SolidCraft CLI 0.63.0, then run sketch and
   feature regressions before treating the fix as complete.
2. Build a sanitized census over pre-2015 files comparing handle curves, curve-record flags,
   endpoint closure, region records and construction geometry. Check for counterexamples with
   flag-1 construction or incomplete/duplicate sets.
3. Keep SolidCraft CLI 0.63.0 as the acceptance guide; report any kernel error only after a
   valid feature design reaches evaluation.

## Reproduction artifacts

Sanitized local reports (not source inputs): `out/review-ctc04.md` and
`out/review-ctc04-triage.md`. Source model is the public NIST CTC PMI SolidWorks 2012 sample;
sample files remain unmodified and are not included in this repository.
