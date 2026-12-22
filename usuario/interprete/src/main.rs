#![no_std]
#![no_main]

extern crate alloc;

use biblioteca as nv;

nv::programa!(principal);

fn principal(_inicio: nv::Inicio) -> i64 {
    0
}
