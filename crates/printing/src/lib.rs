#![cfg(windows)]

mod native;
pub use native::{tinypdf_print_abi, tinypdf_print_list, tinypdf_print_spool};
