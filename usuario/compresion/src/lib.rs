//! Lo que comparten quienes descomprimen: deflate (RFC 1950 y 1951), zstd
//! (RFC 8878) y las sumas de sus contenedores. Lo usan `btrfs`, que
//! descomprime de una vez, y `paquetes`, que lo hace en flujo.
//! Declaración: `docs/declaraciones/compresion.md`.

#![no_std]

extern crate alloc;

pub mod sumas;
pub mod xxhash;
pub mod zlib;
pub mod zstd;
