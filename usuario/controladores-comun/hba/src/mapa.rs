//! El camino directo de un volumen RAID: en qué disco y en qué bloque cae una
//! lectura, según el mapa que da el firmware (hpsa y smartpqi usan la misma
//! geometría). Solo se resuelve lo que entra entero en una tira de un disco; lo
//! demás va por el camino del firmware.

/// Niveles RAID como los numera el firmware.
pub mod nivel {
    pub const R0: u8 = 0;
    pub const R4: u8 = 1;
    /// También RAID 10.
    pub const R1: u8 = 2;
    /// También RAID 50.
    pub const R5: u8 = 3;
    pub const R51: u8 = 4;
    /// También RAID 60.
    pub const R6: u8 = 5;
    /// RAID 1 triple (ADM).
    pub const ADM: u8 = 6;

    pub fn nombre(n: u8) -> &'static str {
        match n {
            R0 => "RAID 0",
            R4 => "RAID 4",
            R1 => "RAID 1(+0)",
            R5 => "RAID 5(0)",
            R51 => "RAID 5+1",
            R6 => "RAID 6(0)",
            ADM => "RAID 1(+0) ADM",
            _ => "nivel desconocido",
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Geometria {
    pub bloques_volumen: u64,
    /// Bloques del disco por bloque del volumen, como exponente de dos.
    pub desplazamiento_bloque: u8,
    pub desplazamiento_paridad: u8,
    pub bloques_tira: u16,
    pub primer_bloque: u64,
    pub discos_datos: u16,
    pub discos_metadatos: u16,
    pub filas: u16,
    pub copias: u16,
}

/// Dónde cae: la entrada del mapa, el bloque del disco y cuántos.
#[derive(Clone, Copy, Debug)]
pub struct Lugar {
    pub entrada: usize,
    pub bloque: u64,
    pub bloques: u32,
}

impl Geometria {
    /// `turno` reparte las lecturas entre las copias de un espejo. `None`: por
    /// el camino del firmware.
    pub fn ubicar(&self, nivel_raid: u8, primero: u64, bloques: u32, turno: u32) -> Option<Lugar> {
        let tira = u64::from(self.bloques_tira);
        let datos = u64::from(self.discos_datos);
        let por_fila = tira.checked_mul(datos)?;
        let filas = u64::from(self.filas);
        let ultimo = primero.checked_add(u64::from(bloques).checked_sub(1)?)?;
        if por_fila == 0 || filas == 0 || ultimo >= self.bloques_volumen {
            return None;
        }
        let total = datos + u64::from(self.discos_metadatos);
        // En RAID 5 y 6 con varios grupos, las filas se cuentan por vuelta de
        // todos ellos.
        let grupos = if matches!(nivel_raid, nivel::R5 | nivel::R6) { u64::from(self.copias).max(1) } else { 1 };
        let vuelta = por_fila.checked_mul(grupos)?;
        let (fila, otra) = (primero / vuelta, ultimo / vuelta);
        let (grupo, otro_grupo) = ((primero % vuelta) / por_fila, (ultimo % vuelta) / por_fila);
        let (dentro, dentro_ultimo) = ((primero % vuelta) % por_fila, (ultimo % vuelta) % por_fila);
        let columna = dentro / tira;
        if fila != otra || grupo != otro_grupo || columna != dentro_ultimo / tira {
            return None;
        }
        let fila_mapa = (fila >> u32::from(self.desplazamiento_paridad.min(63))) % filas;
        let base = fila_mapa.checked_mul(total)?.checked_add(columna)?;
        let entrada = match nivel_raid {
            nivel::R0 => base,
            nivel::R1 | nivel::ADM => {
                let copias = if nivel_raid == nivel::R1 { 2 } else { 3 };
                if u64::from(self.copias) != copias {
                    return None;
                }
                base.checked_add((u64::from(turno) % copias).checked_mul(datos)?)?
            }
            nivel::R5 | nivel::R6 => base.checked_add(grupo.checked_mul(filas)?.checked_mul(total)?)?,
            _ => return None,
        };
        let bloque = fila.checked_mul(tira)?.checked_add(dentro - columna * tira)?.checked_add(self.primer_bloque)?;
        let s = u32::from(self.desplazamiento_bloque.min(16));
        Some(Lugar {
            entrada: usize::try_from(entrada).ok()?,
            bloque: bloque.checked_shl(s)?,
            bloques: bloques.checked_shl(s)?,
        })
    }
}

/// La orden de lectura o escritura que va al disco: la de 10 bytes si entra.
pub fn orden_al_disco(escribe: bool, bloque: u64, bloques: u32) -> ([u8; 16], usize) {
    let mut c = [0u8; 16];
    match (u32::try_from(bloque), u16::try_from(bloques)) {
        (Ok(b), Ok(n)) => {
            c[0] = if escribe { 0x2a } else { 0x28 };
            c[2..6].copy_from_slice(&b.to_be_bytes());
            c[7..9].copy_from_slice(&n.to_be_bytes());
            (c, 10)
        }
        _ => {
            c[0] = if escribe { 0x8a } else { 0x88 };
            c[2..10].copy_from_slice(&bloque.to_be_bytes());
            c[10..14].copy_from_slice(&bloques.to_be_bytes());
            (c, 16)
        }
    }
}
