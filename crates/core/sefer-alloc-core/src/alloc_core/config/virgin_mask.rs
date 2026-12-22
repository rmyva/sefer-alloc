//! One bit per magazine slot: `u16` for the 16-slot magazine, `u64` under
//! #571 `lever-d` (64 slots).

#[cfg(not(feature = "lever-d"))]
#[doc(hidden)]
pub type VirginMask = u16;
#[cfg(feature = "lever-d")]
#[doc(hidden)]
pub type VirginMask = u64;
