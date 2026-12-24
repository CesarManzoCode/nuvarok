//! Reparto de las llamadas al sistema de Linux (x86_64) entre las partes.
//! Los números son de su ABI; cada parte los atiende en su `atender`.

use crate::errno::{Errno, Res};
use crate::hilo::Hilo;

/// Argumentos: rdi, rsi, rdx, r10, r8, r9.
pub type Args = [u64; 6];

/// Atiende la llamada `n` de `h`. Las que no existen dan `ENOSYS`, como en un
/// Linux que no las tiene.
pub fn atender(h: &Hilo, n: u64, a: &Args) -> Res {
    match n {
        // Memoria.
        9 | 10 | 11 | 12 | 25..=28 | 149..=152 | 216 | 237..=239 | 256 | 279 | 310 | 311 | 323..=325 | 329..=331 | 440 | 447 | 448 | 450
        | 453 | 462 => crate::memoria::atender(h, n, a),
        // Procesos, hilos, planificación y futex.
        24 | 39 | 56..=61 | 101 | 109..=112 | 121 | 124 | 135 | 140..=148 | 157 | 158 | 186 | 202..=205 | 211 | 218 | 231 | 247 | 251 | 252 | 272..=274
        | 308 | 309 | 312 | 314 | 315 | 317 | 322 | 334 | 435 | 444..=446 | 449 | 454..=456 => crate::procesos::atender(h, n, a),
        // Señales y los relojes que las mandan.
        13..=15 | 34 | 36..=38 | 62 | 127..=131 | 200 | 219 | 222..=226 | 234 | 297 | 424 => crate::senales::atender(h, n, a),
        // Tiempo, identidad, límites y la máquina.
        35 | 63 | 96..=100 | 102..=108 | 113..=120 | 122 | 123 | 125 | 126 | 139 | 153 | 154 | 156 | 159 | 160 | 163 | 164 | 167..=181 | 201 | 227..=230
        | 236 | 246 | 248..=250 | 298 | 302 | 305 | 313 | 318 | 320 | 321 | 459..=461 => crate::sistema::atender(h, n, a),
        // Tuberías, esperas, avisos y comunicación entre procesos.
        7 | 22 | 23 | 29..=31 | 64..=71 | 206..=210 | 213..=215 | 220 | 232 | 233 | 240..=245 | 253..=255 | 270 | 271 | 275 | 276 | 278
        | 281..=284 | 286 | 287 | 289..=291 | 293 | 294 | 300 | 301 | 319 | 333 | 425..=427 | 434 | 438 | 441 => crate::eventos::atender(h, n, a),
        // Sockets.
        41..=55 | 288 | 299 | 307 => crate::red::atender(h, n, a),
        // Todo lo demás son archivos.
        0..=6 | 8 | 16..=21 | 32 | 33 | 40 | 72..=95 | 132..=134 | 136..=138 | 155 | 161 | 162 | 165 | 166 | 187..=199 | 212 | 217 | 221 | 235
        | 257..=269 | 277 | 280 | 285 | 292 | 295 | 296 | 303 | 304 | 306 | 316 | 326..=328 | 332 | 428..=433 | 436 | 437 | 439 | 442 | 443
        | 451 | 452 | 457 | 458 | 463..=469 => crate::archivos::atender(h, n, a),
        _ => Err(Errno::ENOSYS),
    }
}
