//! Nodos huérfanos: nodos que quedaron sin nombre (o con un truncamiento a
//! medias) y que el volumen debe terminar de liberar aunque el sistema se
//! caiga antes.
//!
//! Hay dos formas en el disco, y esta pieza usa las dos:
//!
//! - **La lista clásica**: `s_last_orphan` del superbloque apunta al primer
//!   nodo; cada nodo de la lista guarda en `i_dtime` el número del siguiente.
//! - **El archivo de huérfanos** (característica `orphan_file`): un nodo
//!   especial cuyos bloques son tablas de números de nodo; una ranura en cero
//!   está libre. Cada bloque termina con una firma y una suma. Mientras haya
//!   algún huérfano, el volumen lleva la característica de solo lectura
//!   «huérfanos presentes» para que un sistema viejo no lo monte escribiendo.
//!
//! Un nodo desenlazado que alguien todavía tiene abierto se conserva
//! (`conservados`) y queda anotado en el disco igual que un huérfano: si el
//! sistema se cae, el próximo montaje con escritura lo libera. Al desmontar
//! limpio también quedan anotados, y se recogen en el montaje siguiente.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec;

use comun::archivos::ErrorArchivos;
use comun::bloques::AparatoBloques;

use crate::crc::crc32c;
use crate::extents::Mapeo;
use crate::formato::*;
use crate::volumen::{R, Volumen};

pub(crate) const MAGIA_HUERFANOS: u32 = 0x0b10_ca04;

#[derive(Clone, Copy, Debug)]
pub(crate) struct ArchivoHuerfanos {
    pub nodo: u32,
    pub bloques: u32,
}

#[derive(Clone, Default)]
pub(crate) struct EstadoHuerfanos {
    /// Nodos desenlazados que se conservan hasta `liberar`.
    pub conservados: BTreeSet<u32>,
    /// Nodos anotados en la lista del disco (de cualquiera de las dos formas).
    pub en_lista: BTreeSet<u32>,
    /// Ranura del archivo de huérfanos de cada nodo: (bloque lógico, índice).
    pub ranuras: BTreeMap<u32, (u32, u32)>,
    pub archivo: Option<ArchivoHuerfanos>,
}

impl<B: AparatoBloques> Volumen<B> {
    /// Reconoce el archivo de huérfanos si el volumen lo tiene.
    pub(crate) fn iniciar_archivo_huerfanos(&mut self) -> R<()> {
        self.huerfanos.archivo = None;
        if !self.r.archivo_huerfanos {
            return Ok(());
        }
        let n = l32(&self.sb, sb::ORFANOS_INODO);
        if n == 0 {
            return Ok(());
        }
        let ino = self.leer_inodo_crudo(n)?;
        if !ino.es_regular() {
            return Err(self.dano("el archivo de huérfanos no es un archivo", n as u64, MODO_REGULAR as u64, ino.modo() as u64));
        }
        let bloques = (ino.tamano(false) / self.tb as u64) as u32;
        if bloques == 0 {
            return Err(self.dano("archivo de huérfanos vacío", n as u64, 1, 0));
        }
        self.huerfanos.archivo = Some(ArchivoHuerfanos { nodo: n, bloques });
        Ok(())
    }

    fn entradas_por_bloque_huerfanos(&self) -> usize {
        (self.tb - 8) / 4
    }

    fn csum_bloque_huerfanos(&self, nodo: &Inodo, fisico: u64, d: &[u8]) -> u32 {
        let s = self.semilla_inodo(nodo.num, nodo.generacion());
        let c = crc32c(s, &fisico.to_le_bytes());
        crc32c(c, &d[..self.tb - 8])
    }

    /// Lee un bloque del archivo de huérfanos y lo valida.
    fn leer_bloque_huerfanos(&mut self, nodo: &Inodo, lb: u32) -> R<(u64, vec::Vec<u8>)> {
        let fisico = match self.mapear(nodo, lb as u64, 1)? {
            Mapeo::Mapeado { fisico, .. } => fisico,
            Mapeo::Hueco { .. } => {
                return Err(self.dano("bloque del archivo de huérfanos sin asignar", nodo.num as u64, lb as u64, 0));
            }
        };
        let d = self.meta(fisico)?;
        let tb = self.tb;
        if l32(&d, tb - 8) != MAGIA_HUERFANOS {
            return Err(self.dano("firma del bloque de huérfanos", fisico, MAGIA_HUERFANOS as u64, l32(&d, tb - 8) as u64));
        }
        if self.r.csum {
            let c = self.csum_bloque_huerfanos(nodo, fisico, &d);
            if c != l32(&d, tb - 4) {
                return Err(self.dano("suma del bloque de huérfanos", fisico, c as u64, l32(&d, tb - 4) as u64));
            }
        }
        Ok((fisico, d))
    }

    fn guardar_bloque_huerfanos(&mut self, nodo: &Inodo, fisico: u64, mut d: vec::Vec<u8>) {
        let tb = self.tb;
        e32(&mut d, tb - 8, MAGIA_HUERFANOS);
        if self.r.csum {
            let c = self.csum_bloque_huerfanos(nodo, fisico, &d);
            e32(&mut d, tb - 4, c);
        }
        self.poner_meta(fisico, d);
    }

    /// Anota el nodo como huérfano. El nodo se modifica en memoria si se usa la
    /// lista clásica (`i_dtime`); quien llama lo escribe después.
    pub(crate) fn huerfano_agregar(&mut self, ino: &mut Inodo) -> R<()> {
        if self.huerfanos.en_lista.contains(&ino.num) {
            return Ok(());
        }
        if let Some(arch) = self.huerfanos.archivo {
            let nodo_arch = self.leer_inodo_crudo(arch.nodo)?;
            let por_bloque = self.entradas_por_bloque_huerfanos();
            for lb in 0..arch.bloques {
                let (fisico, mut d) = self.leer_bloque_huerfanos(&nodo_arch, lb)?;
                if let Some(i) = (0..por_bloque).find(|&i| l32(&d, 4 * i) == 0) {
                    e32(&mut d, 4 * i, ino.num);
                    self.guardar_bloque_huerfanos(&nodo_arch, fisico, d);
                    self.huerfanos.ranuras.insert(ino.num, (lb, i as u32));
                    self.huerfanos.en_lista.insert(ino.num);
                    if self.ro_compat() & RO_HUERFANOS_PRESENTES == 0 {
                        let v = self.ro_compat() | RO_HUERFANOS_PRESENTES;
                        e32(&mut self.sb, sb::RO_COMPAT, v);
                    }
                    return self.guardar_sb();
                }
            }
        }
        // Lista clásica (o el archivo de huérfanos está lleno).
        let cabeza = l32(&self.sb, sb::ULTIMO_HUERFANO);
        ino.poner_borrado(cabeza);
        e32(&mut self.sb, sb::ULTIMO_HUERFANO, ino.num);
        self.huerfanos.en_lista.insert(ino.num);
        self.guardar_sb()
    }

    /// Saca el nodo de los huérfanos. Deja `i_dtime` en cero en memoria; quien
    /// llama escribe el nodo.
    pub(crate) fn huerfano_quitar(&mut self, ino: &mut Inodo) -> R<()> {
        if !self.huerfanos.en_lista.contains(&ino.num) {
            return Ok(());
        }
        if let Some((lb, i)) = self.huerfanos.ranuras.get(&ino.num).copied() {
            let arch = self.huerfanos.archivo.expect("archivo de huérfanos");
            let nodo_arch = self.leer_inodo_crudo(arch.nodo)?;
            let (fisico, mut d) = self.leer_bloque_huerfanos(&nodo_arch, lb)?;
            if l32(&d, 4 * i as usize) != ino.num {
                return Err(self.dano("ranura del archivo de huérfanos", fisico, ino.num as u64, l32(&d, 4 * i as usize) as u64));
            }
            e32(&mut d, 4 * i as usize, 0);
            self.guardar_bloque_huerfanos(&nodo_arch, fisico, d);
            self.huerfanos.ranuras.remove(&ino.num);
            self.huerfanos.en_lista.remove(&ino.num);
            if self.huerfanos.ranuras.is_empty() && self.ro_compat() & RO_HUERFANOS_PRESENTES != 0 {
                let v = self.ro_compat() & !RO_HUERFANOS_PRESENTES;
                e32(&mut self.sb, sb::RO_COMPAT, v);
            }
            return self.guardar_sb();
        }
        // Lista clásica: se busca el anterior.
        let siguiente = ino.borrado();
        let mut actual = l32(&self.sb, sb::ULTIMO_HUERFANO);
        if actual == ino.num {
            e32(&mut self.sb, sb::ULTIMO_HUERFANO, siguiente);
        } else {
            let mut pasos = 0u32;
            loop {
                if actual == 0 || actual > self.g.inodos {
                    return Err(self.dano("lista de huérfanos: el nodo no está", ino.num as u64, ino.num as u64, actual as u64));
                }
                pasos += 1;
                if pasos > self.g.inodos {
                    return Err(self.dano("lista de huérfanos con un ciclo", ino.num as u64, 0, actual as u64));
                }
                let mut previo = self.leer_inodo_crudo(actual)?;
                let sig = previo.borrado();
                if sig == ino.num {
                    previo.poner_borrado(siguiente);
                    self.escribir_inodo(&previo)?;
                    break;
                }
                actual = sig;
            }
        }
        ino.poner_borrado(0);
        self.huerfanos.en_lista.remove(&ino.num);
        self.guardar_sb()
    }

    /// Termina de liberar lo que quedó anotado como huérfano (montaje con
    /// escritura). Devuelve cuántos nodos recogió.
    pub(crate) fn procesar_huerfanos(&mut self) -> R<u32> {
        let mut pendientes: vec::Vec<u32> = vec::Vec::new();
        // Lista clásica.
        let mut actual = l32(&self.sb, sb::ULTIMO_HUERFANO);
        let mut pasos = 0u32;
        while actual != 0 {
            pasos += 1;
            if actual > self.g.inodos || pasos > self.g.inodos {
                return Err(self.dano("lista de huérfanos dañada", actual as u64, self.g.inodos as u64, pasos as u64));
            }
            let ino = self.leer_inodo_crudo(actual)?;
            pendientes.push(actual);
            actual = ino.borrado();
        }
        let clasicos = pendientes.len();
        // Archivo de huérfanos.
        if let Some(arch) = self.huerfanos.archivo {
            let nodo_arch = self.leer_inodo_crudo(arch.nodo)?;
            let por_bloque = self.entradas_por_bloque_huerfanos();
            for lb in 0..arch.bloques {
                let (_, d) = self.leer_bloque_huerfanos(&nodo_arch, lb)?;
                for i in 0..por_bloque {
                    let n = l32(&d, 4 * i);
                    if n != 0 {
                        if n > self.g.inodos {
                            return Err(self.dano("número de nodo en el archivo de huérfanos", n as u64, self.g.inodos as u64, n as u64));
                        }
                        self.huerfanos.ranuras.insert(n, (lb, i as u32));
                        self.huerfanos.en_lista.insert(n);
                        pendientes.push(n);
                    }
                }
            }
        }
        for &n in &pendientes[..clasicos] {
            self.huerfanos.en_lista.insert(n);
        }
        let total = pendientes.len() as u32;
        for n in pendientes {
            self.recoger_huerfano(n)?;
        }
        Ok(total)
    }

    /// Recoge un huérfano: sin enlaces se libera entero; con enlaces era un
    /// truncamiento a medias y se termina.
    fn recoger_huerfano(&mut self, n: u32) -> R<()> {
        let mut ino = self.leer_inodo_crudo(n)?;
        if !self.inodo_asignado(n)? || ino.modo() == 0 {
            // Anotado pero ya libre: solo se saca de la lista.
            self.huerfano_quitar(&mut ino)?;
            return self.paso_intermedio();
        }
        if ino.enlaces() == 0 {
            self.liberar_nodo_total(&mut ino)?;
        } else {
            let tam = ino.tamano(self.r.dir_grande);
            self.truncar_contenido_interno(&mut ino, tam, false)?;
            self.huerfano_quitar(&mut ino)?;
            self.escribir_inodo(&ino)?;
        }
        self.paso_intermedio()
    }

    /// Texto de aviso para mostrar al montar.
    pub(crate) fn aviso_huerfanos(n: u32) -> String {
        format!("se recogieron {} nodos huérfanos que dejó un cierre sin terminar", n)
    }
}
