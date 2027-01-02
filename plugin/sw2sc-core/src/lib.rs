//! sw2sc: a clean-room SolidWorks part reader that writes SolidCraft designs with their feature
//! tree. A Rust port of the Python package `sw2sc`, which stays the reference: every module here
//! names the one it ports, and the tests compare the two on the sample parts.

pub mod cfb;
pub mod swfile;
pub mod archive;
pub mod design;
mod redundant;
pub mod left_out;
pub mod on_face;
mod link_points;
pub mod edge_regions;
pub mod line_regions;
pub mod tangent_regions;
pub mod round_profiles;
pub mod shell_cylinder;
pub mod thread_profiles;
pub mod features;
pub mod pyfmt;
pub mod verify;
pub mod fillets;
pub mod search;
#[cfg(not(target_arch = "wasm32"))]
pub mod cli;
pub mod container;
#[cfg(not(target_arch = "wasm32"))]
pub mod fasteners;
#[cfg(not(target_arch = "wasm32"))]
pub mod linked;
mod bands;
pub mod nurbs;
pub mod parasolid;
pub mod xtgeom;
pub mod step;
pub mod colours;
pub mod convert;
pub mod props;
pub mod mates;
pub mod visibility;
pub mod assembly;
