//! Suma de comprobación de 64 bits con semilla, para saber que una página
//! vuelve como se guardó. No es un código de autenticación: la semilla es
//! aleatoria en cada arranque y lo que sale de la máquina va cifrado, así que
//! un cambio en el medio da al descifrar bytes que no se pueden predecir.

const P1: u64 = 0x9E37_79B1_85EB_CA87;
const P2: u64 = 0xC2B2_AE3D_27D4_EB4F;

pub fn suma(semilla: u64, datos: &[u8]) -> u64 {
    let mut vias = [semilla ^ P1, semilla ^ P2, semilla.wrapping_add(P1), semilla.wrapping_add(P2)];
    let mut bloques = datos.chunks_exact(32);
    for b in &mut bloques {
        for (via, p) in vias.iter_mut().zip(b.chunks_exact(8)) {
            let mut x = [0u8; 8];
            x.copy_from_slice(p);
            *via = (*via ^ u64::from_le_bytes(x).wrapping_mul(P2)).rotate_left(31).wrapping_mul(P1);
        }
    }
    let mut h = vias[0].rotate_left(1) ^ vias[1].rotate_left(7) ^ vias[2].rotate_left(12) ^ vias[3].rotate_left(18);
    for &b in bloques.remainder() {
        h = (h ^ u64::from(b).wrapping_mul(P1)).rotate_left(11).wrapping_mul(P2);
    }
    h ^= datos.len() as u64;
    h = (h ^ (h >> 33)).wrapping_mul(P2);
    h = (h ^ (h >> 29)).wrapping_mul(P1);
    h ^ (h >> 32)
}
