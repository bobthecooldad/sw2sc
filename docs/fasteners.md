# Fasteners: SolidWorks Toolbox to SolidCraft

`sw2sc/fasteners.py` turns a Toolbox designation into the parameters of SolidCraft's Insert
Fastener (`parts.insert`). The plugin's `sw2sc/fasteners.rs` is its port; both read one table.

```python
>>> from sw2sc import fasteners
>>> fasteners.convert("ISO 4762 M8 x 45 - 28N").params()
{'family': 'socket_head_cap_screw', 'size': 'M8', 'length': 45.0}
```

The sizes are from `parts.library` of SolidCraft 0.79.0 (`sw2sc/solidcraft_fasteners.json`).

## In assembly import

`sw2sc-linked` and `python -m sw2sc linked` write SolidCraft's own fastener for a part whose
designation is in the table and whose own solid can't be had: its file is missing, the file doesn't
tell which solid is the configuration placed, or that solid isn't the size saved. A part that has
its own solid is kept. The fastener is used only when it fills the box SolidWorks saved for the
configuration (a screw's length within 0.5 mm, a nut's or washer's height within 10 % + 0.3 mm), so
nylon-insert nuts and low-head screws are refused and stay missing. Mates on a substituted part are
not turned into joints.

Checked on SolidCraft 0.79.0 with public assemblies. With the Toolbox files of one removed, the
five fasteners used filled the same boxes as the files' own solids (within 0.01 mm), with centres
of mass within 0.23 mm. Two other assemblies each gained a fastener whose file was never there.

## What matters for locked assemblies

- Lengths are not a limit. SolidCraft takes any length in mm, not only its listed ones.
- A missing diameter, pitch or family is a limit. `convert` returns a `Gap` for it, and the
  converted part's own solid has to stay.
- Fine threads exist only on `socket_head_cap_screw`, `hex_bolt` and `hex_nut`, from M8 up.
- A washer's size is its thread (`M10`); DIN 125 names it by its hole (10.5), which is read as such.

## Standards

`same`: the standard SolidCraft builds, or its equivalent. `near`: same thread and use, some
outside sizes differ. `substitute`: a different part on the same thread; check clearances.
The equivalences are from general knowledge of the standards, not checked against their texts.

| Toolbox standard | SolidCraft family | Fit | Difference |
| --- | --- | --- | --- |
| ISO 4762 | `socket_head_cap_screw` | same |  |
| DIN 912 | `socket_head_cap_screw` | same |  |
| ANSI B18.3.1M | `socket_head_cap_screw` | near | head sizes differ |
| DIN 7984 | `socket_head_cap_screw` | substitute | the original has a low head |
| DIN 6912 | `socket_head_cap_screw` | substitute | the original has a low head |
| ISO 7380 | `button_head_cap_screw` | same |  |
| ISO 7380-1 | `button_head_cap_screw` | same |  |
| ISO 10642 | `countersunk_socket_screw` | same |  |
| DIN 7991 | `countersunk_socket_screw` | near | head sizes differ |
| ISO 7045 | `pan_head_screw` | same |  |
| ISO 4014 | `hex_bolt` | same |  |
| ISO 4017 | `hex_bolt` | same |  |
| DIN 931 | `hex_bolt` | near | across flats differ from ISO at M10, M12, M14 and M22 |
| DIN 933 | `hex_bolt` | near | across flats differ from ISO at M10, M12, M14 and M22 |
| ANSI B18.2.3.5M | `hex_bolt` | near | head sizes differ |
| ISO 4032 | `hex_nut` | same |  |
| ISO 4034 | `hex_nut` | near | grade C nut, height differs |
| DIN 934 | `hex_nut` | near | across flats differ from ISO at M10, M12, M14 and M22 |
| ANSI B18.2.4.1M | `hex_nut` | near | height may differ |
| ISO 7040 | `hex_nut` | substitute | the original is a taller nylon-insert lock nut |
| DIN 985 | `hex_nut` | substitute | the original is a nylon-insert lock nut |
| ISO 4035 | `hex_nut_thin` | same |  |
| DIN 439 | `hex_nut_thin` | near |  |
| ISO 4161 | `hex_nut_flange` | same |  |
| DIN 6923 | `hex_nut_flange` | near |  |
| DIN 6334 | `coupling_nut` | same |  |
| DIN 1624 | `tee_nut` | same |  |
| ISO 7089 | `washer` | same |  |
| DIN 125 | `washer` | near |  |
| ISO 10669 | `washer` | substitute | the original is a washer for screw assemblies |
| ISO 7092 | `washer_narrow` | same |  |
| DIN 433 | `washer_narrow` | same |  |
| ISO 7093 | `washer_large` | same |  |
| DIN 9021 | `washer_large` | same |  |
| ISO 7094 | `washer_extra_large` | same |  |
| DIN 127 | `spring_washer` | same |  |
| ISO 4026 | `set_screw` | same |  |
| DIN 913 | `set_screw` | same |  |
| ISO 4029 | `set_screw` | substitute | the original has a cup point, this one is flat |
| DIN 916 | `set_screw` | substitute | the original has a cup point, this one is flat |
| ISO 4027 | `set_screw_cone` | same |  |
| DIN 914 | `set_screw_cone` | same |  |
| ISO 4028 | `set_screw_dog` | same |  |
| DIN 915 | `set_screw_dog` | same |  |
| ISO 8734 | `dowel_pin` | same |  |
| DIN 6325 | `dowel_pin` | same |  |
| ISO 2338 | `parallel_pin_unhardened` | same |  |
| DIN 7 | `parallel_pin_unhardened` | same |  |
| DIN 7997 | `wood_screw` | same |  |

## Gaps: no SolidCraft family

| Standard | Part |
| --- | --- |
| DIN 471 | external circlip |
| DIN 472 | internal circlip |
| DIN 71412 | lubricating nipple |
| ISO 1207 | slotted cheese head screw |
| ISO 1580 | slotted pan head screw |
| ISO 2009 | slotted countersunk screw |
| ISO 7046 | cross recess countersunk screw |
| ISO 7047 | cross recess raised countersunk screw |
| ISO 1481 | slotted self-tapping screw |
| ISO 7049 | cross recess self-tapping screw |

Also none: inch heavy hex bolts, square bolts and heavy nuts; UNEF threads; metric and inch
retaining rings; keys; rivets.

## Gaps: sizes in the usual range that SolidCraft lacks

The usual ranges are also from general knowledge.

| Standard | Missing |
| --- | --- |
| ISO 4762 | M1.6, M36, M42, M48, M56, M64 |
| ISO 4017 | M1.6, M18, M22, M27, M33, M36, M39, M42, M48, M56, M64 |
| ISO 4032 | M1.6, M18, M22, M27, M33, M36, M39, M42, M48, M56, M64 |
| ISO 7089 | M1.6, M18, M22, M27, M33, M36, M39, M42, M48, M56, M64 |

## Inch parts

SolidCraft has #0 to 1 in UNC and UNF socket screws and nuts, and 1/4 to 1 in hex cap screws.
`fasteners.inch_size(family, diameter, threads_per_inch)` gives its size name. How Toolbox
names an inch size has not been read yet, so `convert` handles metric designations only.
Bearings are not mapped either.

## Seen in the public test models

GrabCAD models only. ISO 4762 M2 to M12 (lengths 4 to 80), ISO 7380 M8, ISO 7045 M3 and M4,
ISO 7089 M3 to M10, ISO 7093 M8, ISO 7040 M3 to M12 (substitute: plain nut), ISO 4034 M16,
DIN 7984 and DIN 6912 (substitute: full head), DIN 472 (gap: circlip). Every size among these
that maps inserts in SolidCraft 0.79.0. The assemblies also name Toolbox heavy hex and square
inch bolts (gaps).

## SolidCraft families and sizes

| Family | Standard | Sizes |
| --- | --- | --- |
| `socket_head_cap_screw` | ISO 4762 | M2, M2.5, M3, M4, M5, M6, M8, M10, M12, M14, M16, M20, M24, M30; fine: M8x1, M10x1.25, M10x1, M12x1.5, M12x1.25, M14x1.5, M16x1.5, M20x1.5, M24x2, M30x2 |
| `button_head_cap_screw` | ISO 7380-1 | M2, M2.5, M3, M4, M5, M6, M8, M10, M12, M16 |
| `countersunk_socket_screw` | ISO 10642 | M2, M2.5, M3, M4, M5, M6, M8, M10, M12, M14, M16, M20 |
| `pan_head_screw` | ISO 7045 | M1.6, M2, M2.5, M3, M3.5, M4, M5, M6, M8, M10 |
| `hex_bolt` | ISO 4014 / ISO 4017 | M2, M2.5, M3, M4, M5, M6, M8, M10, M12, M14, M16, M20, M24, M30; fine: M8x1, M10x1.25, M10x1, M12x1.5, M12x1.25, M14x1.5, M16x1.5, M20x2, M20x1.5, M24x2, M30x2 |
| `hex_nut` | ISO 4032 | M2, M2.5, M3, M4, M5, M6, M8, M10, M12, M14, M16, M20, M24, M30; fine: M8x1, M10x1.25, M10x1, M12x1.5, M12x1.25, M14x1.5, M16x1.5, M20x2, M20x1.5, M24x2, M30x2 |
| `hex_nut_thin` | ISO 4035 | M3, M4, M5, M6, M8, M10, M12, M14, M16, M18, M20, M22, M24, M27, M30, M33, M36 |
| `coupling_nut` | DIN 6334 | M6, M8, M10, M12, M14, M16, M18, M20, M22, M24, M30, M36 |
| `hex_nut_flange` | ISO 4161 | M5, M6, M8, M10, M12, M14, M16, M20 |
| `washer` | ISO 7089 | M2, M2.5, M3, M4, M5, M6, M8, M10, M12, M14, M16, M20, M24, M30 |
| `washer_narrow` | ISO 7092 / DIN 433 | M1.6, M2, M2.5, M3, M4, M5, M6, M8, M10, M12, M14, M16, M20, M24, M30, M36 |
| `washer_large` | ISO 7093-1 / DIN 9021 | M3, M3.5, M4, M5, M6, M8, M10, M12, M14, M16, M18, M20, M22, M24, M27, M30, M33, M36 |
| `washer_extra_large` | ISO 7094 | M5, M6, M8, M10, M12, M14, M16, M18, M20, M22, M24, M27, M30, M33, M36 |
| `spring_washer` | DIN 127 | M3, M4, M5, M6, M8, M10, M12, M14, M16, M18, M20, M22, M24 |
| `set_screw` | ISO 4026 | M1.6, M2, M2.5, M3, M4, M5, M6, M8, M10, M12, M16, M20, M24 |
| `set_screw_cone` | ISO 4027 | M1.6, M2, M2.5, M3, M4, M5, M6, M8, M10, M12, M16, M20, M24 |
| `set_screw_dog` | ISO 4028 | M1.6, M2, M2.5, M3, M4, M5, M6, M8, M10, M12, M16, M20, M24 |
| `shoulder_screw` | ISO 7379 (similar to) | 4, 5, 6, 8, 10, 12, 16, 20, 24 |
| `dowel_pin` | ISO 8734 | 2, 3, 4, 5, 6, 8, 10, 12, 16 |
| `parallel_pin_unhardened` | ISO 2338 | 0.6, 0.8, 1, 1.2, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10, 12, 16, 20, 25, 30, 40, 50 |
| `bearing` | ISO 15 (600/6000/6200/68/69 series) | 625, 626, 608, 6000, 6001, 6002, 6003, 6004, 6005, 6006, 6007, 6008, 6009, 6010, 6200, 6201, 6202, 6203, 6204, 6205, 6206, 6207, 6208, 6209, 6210, 681, 682, 683, 684, 685, 686, 687, 688, 689, 6800, 6801, 6802, 6803, 6804, 6805, 6806, 6807, 6808, 6809, 6810, 682ZZ, 683ZZ, 684ZZ, 685ZZ, 686ZZ, 687ZZ, 688ZZ, 689ZZ, 691, 692, 693, 694, 695, 696, 697, 698, 699, 6900, 6901, 6902, 6903, 6904, 6905, 6906, 6907, 6908, 6909, 6910, 692ZZ, 693ZZ |
| `wood_screw` | DIN 7997 | 3, 3.5, 4, 4.5, 5, 6 |
| `tee_nut` | DIN 1624 | M4, M5, M6, M8, M10 |
| `hex_bolt_gost` | GOST 7798-70 | M6, M8, M10, M12, M14, M16, M18, M20, M22, M24, M27, M30, M36, M42, M48 |
| `socket_head_cap_screw_gost` | GOST 11738-84 | M3, M4, M5, M6, M8, M10, M12, M14, M16, M18, M20, M22, M24, M27, M30, M33, M36 |
| `set_screw_gost` | GOST 11074-93 | M1.6, M2, M2.5, M3, M4, M5, M6, M8, M10, M12, M16, M20, M24 |
| `hex_nut_gost` | GOST 5915-70 | M1.6, M2, M2.5, M3, M3.5, M4, M5, M6, M8, M10, M12, M14, M16, M18, M20, M22, M24, M27, M30, M36, M42, M48 |
| `hex_nut_thin_gost` | GOST 5916-70 | M1, M1.4, M1.6, M2, M2.5, M3, M3.5, M4, M5, M6, M8, M10, M12, M14, M16, M18, M20, M22, M24, M27, M30, M36, M42, M48 |
| `washer_gost` | GOST 11371-78 | M1, M1.2, M1.4, M1.6, M2, M2.5, M3, M3.5, M4, M5, M6, M8, M10, M12, M14, M16, M18, M20, M22, M24, M27, M30, M33, M36, M39, M42, M48 |
| `washer_large_gost` | GOST 6958-78 | M1, M1.2, M1.6, M2, M2.5, M3, M3.5, M4, M5, M6, M8, M10, M12, M14, M16, M18, M20, M22, M24, M27, M30, M36 |
| `dowel_pin_gost` | GOST 3128-70 | 0.6, 0.8, 1, 1.2, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10, 12, 16, 20, 25, 30, 40, 50 |
| `hex_cap_screw_inch` | ASME B18.2.1 | 1/4-20 UNC, 1/4-28 UNF, 5/16-18 UNC, 5/16-24 UNF, 3/8-16 UNC, 3/8-24 UNF, 7/16-14 UNC, 7/16-20 UNF, 1/2-13 UNC, 1/2-20 UNF, 5/8-11 UNC, 5/8-18 UNF, 3/4-10 UNC, 3/4-16 UNF, 7/8-9 UNC, 7/8-14 UNF, 1-8 UNC, 1-12 UNF |
| `socket_head_cap_screw_inch` | ASME B18.3 | #0-80 UNF, #1-64 UNC, #1-72 UNF, #2-56 UNC, #2-64 UNF, #3-48 UNC, #3-56 UNF, #4-40 UNC, #4-48 UNF, #5-40 UNC, #5-44 UNF, #6-32 UNC, #6-40 UNF, #8-32 UNC, #8-36 UNF, #10-24 UNC, #10-32 UNF, 1/4-20 UNC, 1/4-28 UNF, 5/16-18 UNC, 5/16-24 UNF, 3/8-16 UNC, 3/8-24 UNF, 7/16-14 UNC, 7/16-20 UNF, 1/2-13 UNC, 1/2-20 UNF, 5/8-11 UNC, 5/8-18 UNF, 3/4-10 UNC, 3/4-16 UNF, 7/8-9 UNC, 7/8-14 UNF, 1-8 UNC, 1-12 UNF |
| `button_head_cap_screw_inch` | ASME B18.3 | #0-80 UNF, #1-64 UNC, #1-72 UNF, #2-56 UNC, #2-64 UNF, #3-48 UNC, #3-56 UNF, #4-40 UNC, #4-48 UNF, #5-40 UNC, #5-44 UNF, #6-32 UNC, #6-40 UNF, #8-32 UNC, #8-36 UNF, #10-24 UNC, #10-32 UNF, 1/4-20 UNC, 1/4-28 UNF, 5/16-18 UNC, 5/16-24 UNF, 3/8-16 UNC, 3/8-24 UNF, 1/2-13 UNC, 1/2-20 UNF, 5/8-11 UNC, 5/8-18 UNF |
| `countersunk_socket_screw_inch` | ASME B18.3 | #0-80 UNF, #1-64 UNC, #1-72 UNF, #2-56 UNC, #2-64 UNF, #3-48 UNC, #3-56 UNF, #4-40 UNC, #4-48 UNF, #5-40 UNC, #5-44 UNF, #6-32 UNC, #6-40 UNF, #8-32 UNC, #8-36 UNF, #10-24 UNC, #10-32 UNF, 1/4-20 UNC, 1/4-28 UNF, 5/16-18 UNC, 5/16-24 UNF, 3/8-16 UNC, 3/8-24 UNF, 7/16-14 UNC, 7/16-20 UNF, 1/2-13 UNC, 1/2-20 UNF, 5/8-11 UNC, 5/8-18 UNF, 3/4-10 UNC, 3/4-16 UNF, 7/8-9 UNC, 7/8-14 UNF, 1-8 UNC, 1-12 UNF |
| `set_screw_cup_inch` | ASME B18.3 | #0-80 UNF, #1-64 UNC, #1-72 UNF, #2-56 UNC, #2-64 UNF, #3-48 UNC, #3-56 UNF, #4-40 UNC, #4-48 UNF, #5-40 UNC, #5-44 UNF, #6-32 UNC, #6-40 UNF, #8-32 UNC, #8-36 UNF, #10-24 UNC, #10-32 UNF, 1/4-20 UNC, 1/4-28 UNF, 5/16-18 UNC, 5/16-24 UNF, 3/8-16 UNC, 3/8-24 UNF, 7/16-14 UNC, 7/16-20 UNF, 1/2-13 UNC, 1/2-20 UNF, 5/8-11 UNC, 5/8-18 UNF, 3/4-10 UNC, 3/4-16 UNF, 7/8-9 UNC, 7/8-14 UNF, 1-8 UNC, 1-12 UNF |
| `hex_nut_inch` | ASME B18.2.2 | 1/4-20 UNC, 1/4-28 UNF, 5/16-18 UNC, 5/16-24 UNF, 3/8-16 UNC, 3/8-24 UNF, 7/16-14 UNC, 7/16-20 UNF, 1/2-13 UNC, 1/2-20 UNF, 5/8-11 UNC, 5/8-18 UNF, 3/4-10 UNC, 3/4-16 UNF, 7/8-9 UNC, 7/8-14 UNF, 1-8 UNC, 1-12 UNF |
| `machine_screw_nut_inch` | ASME B18.2.2 | #0-80 UNF, #1-64 UNC, #1-72 UNF, #2-56 UNC, #2-64 UNF, #3-48 UNC, #3-56 UNF, #4-40 UNC, #4-48 UNF, #5-40 UNC, #5-44 UNF, #6-32 UNC, #6-40 UNF, #8-32 UNC, #8-36 UNF, #10-24 UNC, #10-32 UNF |
| `washer_sae` | ANSI B18.22.1 Type A | 1/4, 5/16, 3/8, 7/16, 1/2, 5/8, 3/4, 7/8, 1 |
| `washer_uss` | ANSI B18.22.1 Type A | 1/4, 5/16, 3/8, 7/16, 1/2, 5/8, 3/4, 7/8, 1 |
| `lock_washer_inch` | ASME B18.21.1 | #2, #3, #4, #5, #6, #8, #10, 1/4, 5/16, 3/8, 7/16, 1/2, 5/8, 3/4, 7/8, 1 |
