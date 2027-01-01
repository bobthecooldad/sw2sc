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

The fastener keeps SolidWorks' name: its component and part number are the configuration's
designation (`DIN 912 M6 x 20`), though SolidCraft's own size table builds it.

`sw2sc-linked` and `python -m sw2sc linked` write SolidCraft's own fastener for a part whose
designation is in the table and whose own solid can't be had: its file is missing, the file doesn't
tell which solid is the configuration placed, or that solid isn't the size saved. A part that has
its own solid is kept. The fastener is used only when it fills the box SolidWorks saved for the
configuration (for a `same` part, a screw's length within 0.5 mm and a nut's or washer's height
within 10 % + 0.3 mm; wider for `near` and `substitute`). A nylon-insert nut comes in as a plain
nut centred in the saved box, so its face can sit about half the height difference off its seat.
A low-head screw keeps its seat and its head stands proud. Mates on a substituted part are not
turned into joints.

Checked on SolidCraft 0.79.0 with public assemblies. With the Toolbox files of one removed, the
eight fasteners used include five exact ones that filled the same boxes as the files' own solids
(within 0.01 mm, centres of mass within 0.23 mm), and two nylon-insert nut sizes and one low-head
screw about 1 mm off in height. Two other assemblies each gained a fastener whose file was never there.

## What matters for locked assemblies

- Lengths are not a limit. SolidCraft takes any length in mm, not only its listed ones.
- A missing diameter, pitch or family is a limit. `convert` returns a `Gap` for it, and the
  converted part's own solid has to stay.
- Fine threads exist only on `socket_head_cap_screw`, `hex_bolt` and `hex_nut`, from M8 up.
- A washer's size is its thread (`M10`); DIN 125 names it by its hole (10.5), which is read as such.

## Standards

`same`: the standard SolidCraft builds, or its equivalent. `near`: same thread and use, some
outside sizes differ. `substitute`: a different part on the same thread; check clearances.
ISO, DIN, GB and ANSI are covered; `GB` rows are written without the `/T`, and a year
(`GB/T 70.1-2000`) is skipped.

The GB/ISO/DIN pairs for screws, nuts, washers and pins follow a public
[cross-reference table](https://blog.csdn.net/weixin_42306055/article/details/112828131); GB set
screws, spring and flange parts, and how far each differs, are from general knowledge. None is
checked against a standard's own text.

A DIN 931/933/934 hex part is wider or narrower across its flats than the ISO one SolidCraft
builds, at M10, M12, M14 and M22. A `near` or `substitute` part may therefore differ from the saved
box by that much: it is placed with its thread and length right and the difference noted.

| Toolbox standard | SolidCraft family | Fit | Difference |
| --- | --- | --- | --- |
| ANSI B18.2.3.5M | `hex_bolt` | near | head sizes differ |
| ANSI B18.2.1 | `hex_cap_screw_inch` | same |  |
| ANSI B18.2.4.1M | `hex_nut` | near | height may differ |
| ANSI B18.2.2 | `hex_nut_inch` | same |  |
| ANSI B18.3.1M | `socket_head_cap_screw` | near | head sizes differ |
| DIN 7991 | `countersunk_socket_screw` | near | head sizes differ |
| DIN 6334 | `coupling_nut` | same |  |
| DIN 6325 | `dowel_pin` | same |  |
| DIN 931 | `hex_bolt` | near | across flats differ from ISO at M10, M12, M14 and M22 |
| DIN 933 | `hex_bolt` | near | across flats differ from ISO at M10, M12, M14 and M22 |
| DIN 960 | `hex_bolt` | near | across flats differ from ISO at M10, M12, M14 and M22 |
| DIN 961 | `hex_bolt` | near | across flats differ from ISO at M10, M12, M14 and M22 |
| DIN 601 | `hex_bolt` | near | across flats differ from ISO at M10, M12, M14 and M22 |
| DIN 558 | `hex_bolt` | near | across flats differ from ISO at M10, M12, M14 and M22 |
| DIN 934 | `hex_nut` | near | across flats differ from ISO at M10, M12, M14 and M22 |
| DIN 985 | `hex_nut` | substitute | the original is a nylon-insert lock nut |
| DIN 555 | `hex_nut` | near | across flats differ from ISO at M10, M12, M14 and M22 |
| DIN 971-1 | `hex_nut` | near | height may differ |
| DIN 971-2 | `hex_nut` | near | the original is taller |
| DIN 982 | `hex_nut` | substitute | the original is a nylon-insert lock nut |
| DIN 6923 | `hex_nut_flange` | near |  |
| DIN 439 | `hex_nut_thin` | near |  |
| DIN 7985 | `pan_head_screw` | near | head sizes differ |
| DIN 7 | `parallel_pin_unhardened` | same |  |
| DIN 913 | `set_screw` | same |  |
| DIN 916 | `set_screw` | substitute | the original has a cup point, this one is flat |
| DIN 914 | `set_screw_cone` | same |  |
| DIN 915 | `set_screw_dog` | same |  |
| DIN 912 | `socket_head_cap_screw` | same |  |
| DIN 7984 | `socket_head_cap_screw` | substitute | the original has a low head |
| DIN 6912 | `socket_head_cap_screw` | substitute | the original has a low head |
| DIN 127 | `spring_washer` | same |  |
| DIN 1624 | `tee_nut` | same |  |
| DIN 125 | `washer` | near |  |
| DIN 9021 | `washer_large` | same |  |
| DIN 433 | `washer_narrow` | same |  |
| DIN 7997 | `wood_screw` | same |  |
| GB 70.2 | `button_head_cap_screw` | same |  |
| GB 70.3 | `countersunk_socket_screw` | same |  |
| GB 119.2 | `dowel_pin` | same |  |
| GB 5782 | `hex_bolt` | same |  |
| GB 5783 | `hex_bolt` | same |  |
| GB 5785 | `hex_bolt` | same |  |
| GB 5786 | `hex_bolt` | same |  |
| GB 5780 | `hex_bolt` | near | grade C bolt |
| GB 5781 | `hex_bolt` | near | grade C screw |
| GB 6170 | `hex_nut` | same |  |
| GB 6171 | `hex_nut` | same |  |
| GB 6175 | `hex_nut` | near | the original is taller |
| GB 6176 | `hex_nut` | near | the original is taller |
| GB 41 | `hex_nut` | near | grade C nut, height differs |
| GB 889.1 | `hex_nut` | substitute | the original is a nylon-insert lock nut |
| GB 889.2 | `hex_nut` | substitute | the original is a nylon-insert lock nut |
| GB 6072.2 | `hex_nut` | substitute | the original is a nylon-insert lock nut |
| GB 6177 | `hex_nut_flange` | near |  |
| GB 6177.1 | `hex_nut_flange` | near |  |
| GB 6172.1 | `hex_nut_thin` | same |  |
| GB 6173 | `hex_nut_thin` | same |  |
| GB 6174 | `hex_nut_thin` | near | no chamfer on the original |
| GB 818 | `pan_head_screw` | same |  |
| GB 119.1 | `parallel_pin_unhardened` | same |  |
| GB 77 | `set_screw` | same |  |
| GB 80 | `set_screw` | substitute | the original has a cup point, this one is flat |
| GB 78 | `set_screw_cone` | same |  |
| GB 79 | `set_screw_dog` | same |  |
| GB 70.1 | `socket_head_cap_screw` | same |  |
| GB 93 | `spring_washer` | near | section may differ |
| GB 97.1 | `washer` | same |  |
| GB 97.2 | `washer` | near | the original is chamfered |
| GB 95 | `washer` | near | product grade C |
| GB 97.5 | `washer` | substitute | the original is a washer for screw assemblies |
| GB 5287 | `washer_extra_large` | same |  |
| GB 96 | `washer_large` | same |  |
| GB 96.1 | `washer_large` | same |  |
| GB 96.2 | `washer_large` | near | product grade C |
| GB 848 | `washer_narrow` | same |  |
| ISO 7380 | `button_head_cap_screw` | same |  |
| ISO 7380-1 | `button_head_cap_screw` | same |  |
| ISO 10642 | `countersunk_socket_screw` | same |  |
| ISO 8734 | `dowel_pin` | same |  |
| ISO 4014 | `hex_bolt` | same |  |
| ISO 4017 | `hex_bolt` | same |  |
| ISO 4016 | `hex_bolt` | near | grade C bolt |
| ISO 4018 | `hex_bolt` | near | grade C screw |
| ISO 8765 | `hex_bolt` | same |  |
| ISO 8676 | `hex_bolt` | same |  |
| ISO 4032 | `hex_nut` | same |  |
| ISO 4034 | `hex_nut` | near | grade C nut, height differs |
| ISO 7040 | `hex_nut` | substitute | the original is a taller nylon-insert lock nut |
| ISO 8673 | `hex_nut` | same |  |
| ISO 4033 | `hex_nut` | near | the original is taller |
| ISO 8674 | `hex_nut` | near | the original is taller |
| ISO 10511 | `hex_nut` | substitute | the original is a nylon-insert lock nut |
| ISO 4161 | `hex_nut_flange` | same |  |
| ISO 4035 | `hex_nut_thin` | same |  |
| ISO 8675 | `hex_nut_thin` | same |  |
| ISO 4036 | `hex_nut_thin` | near | no chamfer on the original |
| ISO 7045 | `pan_head_screw` | same |  |
| ISO 2338 | `parallel_pin_unhardened` | same |  |
| ISO 4026 | `set_screw` | same |  |
| ISO 4029 | `set_screw` | substitute | the original has a cup point, this one is flat |
| ISO 4027 | `set_screw_cone` | same |  |
| ISO 4028 | `set_screw_dog` | same |  |
| ISO 4762 | `socket_head_cap_screw` | same |  |
| ISO 7089 | `washer` | same |  |
| ISO 10669 | `washer` | substitute | the original is a washer for screw assemblies |
| ISO 7090 | `washer` | near | the original is chamfered |
| ISO 7091 | `washer` | near | product grade C |
| ISO 7094 | `washer_extra_large` | same |  |
| ISO 7093 | `washer_large` | same |  |
| ISO 7092 | `washer_narrow` | same |  |

## Gaps: no SolidCraft family

| Standard | Part |
| --- | --- |
| DIN 137 | wave washer |
| DIN 1481 | spring pin |
| DIN 1587 | domed nut |
| DIN 471 | external circlip |
| DIN 472 | internal circlip |
| DIN 580 | lifting eye bolt |
| DIN 6797 | tooth lock washer |
| DIN 6798 | serrated lock washer |
| DIN 6799 | E-clip |
| DIN 6885 | parallel key |
| DIN 6921 | flange bolt |
| DIN 71412 | lubricating nipple |
| DIN 84 | slotted cheese head screw |
| DIN 85 | slotted pan head screw |
| DIN 94 | split pin |
| DIN 963 | slotted countersunk screw |
| DIN 964 | slotted raised countersunk screw |
| DIN 965 | cross recess countersunk screw |
| DIN 966 | cross recess raised countersunk screw |
| GB 1096 | parallel key |
| GB 65 | slotted cheese head screw |
| GB 67 | slotted pan head screw |
| GB 68 | slotted countersunk screw |
| GB 69 | slotted raised countersunk screw |
| GB 819.1 | cross recess countersunk screw |
| GB 819.2 | cross recess countersunk screw |
| GB 820 | cross recess raised countersunk screw |
| GB 879.1 | spring pin |
| GB 893 | internal circlip |
| GB 893.1 | internal circlip |
| GB 894 | external circlip |
| GB 894.1 | external circlip |
| GB 91 | split pin |
| ISO 1207 | slotted cheese head screw |
| ISO 1234 | split pin |
| ISO 1481 | slotted self-tapping screw |
| ISO 1580 | slotted pan head screw |
| ISO 2009 | slotted countersunk screw |
| ISO 2010 | slotted raised countersunk screw |
| ISO 7042 | all-metal lock nut |
| ISO 7046 | cross recess countersunk screw |
| ISO 7047 | cross recess raised countersunk screw |
| ISO 7048 | cross recess cheese head screw |
| ISO 7049 | cross recess self-tapping screw |
| ISO 8733 | dowel pin with an internal thread |
| ISO 8735 | dowel pin with an internal thread |
| ISO 8752 | spring pin |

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
A Toolbox ANSI inch part is known by its file name (`..._ai`), which gives the family, and its
configuration's thread and length (`0.25-20x0.75`). No public inch file seen so far shows how
Toolbox names its sizes, so this is untested on real parts; the box check keeps a misread size
out. Inch washers and bearings are not mapped.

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
