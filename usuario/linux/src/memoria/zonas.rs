//! Las zonas de un espacio: qué hay mapeado y con qué permisos. Aquí solo se
//! lleva la cuenta; quien cambia los mapeos del núcleo es `memoria`.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use nv::Memoria;

use crate::archivo::Abierto;
use crate::errno::{Errno, Res};
use crate::usuario;

pub const PAGINA: u64 = 4096;
/// Lo más bajo que un programa puede mapear (`vm.mmap_min_addr`).
pub const MINIMA: u64 = 0x1_0000;
/// Lo que queda libre debajo de una zona que crece hacia abajo.
pub const GUARDA_PILA: u64 = 256 * PAGINA;
/// Lo más alto que un programa puede mapear. En medio hay un hueco que no es
/// suyo (`usuario::TRAMOS`): ninguna zona lo toca.
pub const TOPE: u64 = usuario::FIN;
/// Tamaño de un objeto anónimo con lugar para que la zona crezca a los lados.
/// Las páginas se cuentan al tocarlas: el tamaño no cuesta.
const HOLGADO: u64 = 256 << 30;
/// Zonas más grandes que esto llevan un objeto a su medida.
const MAYOR_HOLGADA: u64 = 64 << 30;
/// Lo más que se le pide a un objeto; el núcleo no los da de más de 16 TiB.
pub const MAYOR_OBJETO: u64 = 8 << 40;

/// `PROT_*`.
pub mod prot {
    pub const LEER: u32 = 1;
    pub const ESCRIBIR: u32 = 2;
    pub const EJECUTAR: u32 = 4;
    pub const TODO: u32 = LEER | ESCRIBIR | EJECUTAR;
}

/// Lo que distingue a una zona.
pub mod clase {
    pub const COMPARTIDA: u32 = 1 << 0;
    /// Crece hacia abajo con los fallos (`MAP_GROWSDOWN`, la pila).
    pub const CRECE: u32 = 1 << 1;
    /// `mlock`.
    pub const FIJADA: u32 = 1 << 2;
    /// `MADV_DONTFORK`, `MADV_WIPEONFORK`, `MADV_DONTDUMP`.
    pub const SIN_HEREDAR: u32 = 1 << 3;
    pub const VACIA_AL_HEREDAR: u32 = 1 << 4;
    pub const SIN_VOLCAR: u32 = 1 << 5;
    /// `mseal`.
    pub const SELLADA: u32 = 1 << 6;
    pub const SIN_RESERVA: u32 = 1 << 7;
}

/// Un objeto de memoria del núcleo, con lo que se le pregunta seguido.
pub struct Objeto {
    pub memoria: Arc<Memoria>,
    /// Número del núcleo: el mismo desde cualquier manija.
    pub id: u64,
    /// Tamaño si no cambia; `None` = se pregunta (un archivo crece y encoge).
    fijo: Option<u64>,
    /// `mremap` se llevó una parte: sus desplazamientos ya no siguen a las
    /// direcciones, y una zona vecina no puede tomar los que siguen.
    movido: AtomicBool,
}

impl Objeto {
    pub fn de(memoria: Arc<Memoria>, fijo: Option<u64>) -> Res<Arc<Objeto>> {
        let id = memoria.info()?.id;
        Ok(Arc::new(Objeto { memoria, id, fijo, movido: AtomicBool::new(false) }))
    }

    pub fn anonimo(tamano: u64) -> Res<Arc<Objeto>> {
        let m = Memoria::crear(tamano).map_err(super::error_de)?;
        Objeto::de(Arc::new(m), Some(tamano))
    }

    /// Objeto para una zona anónima privada de `largo` bytes en `direccion`,
    /// y su desplazamiento en él.
    pub fn para_anonima(direccion: u64, largo: u64) -> Res<(Arc<Objeto>, u64)> {
        if largo > MAYOR_HOLGADA {
            return Ok((Objeto::anonimo(largo)?, 0));
        }
        Ok((Objeto::anonimo(HOLGADO)?, HOLGADO / 2 + direccion % (1 << 30)))
    }

    /// Bytes que tiene.
    pub fn tamano(&self) -> u64 {
        self.fijo.unwrap_or_else(|| self.memoria.tamano().unwrap_or(0))
    }

    /// Hasta dónde se puede mapear: la última página, aunque esté a medias.
    pub fn fin(&self) -> u64 {
        self.tamano().checked_next_multiple_of(PAGINA).unwrap_or(0)
    }

    pub fn mover(&self) {
        self.movido.store(true, Ordering::Relaxed);
    }

    pub fn movido(&self) -> bool {
        self.movido.load(Ordering::Relaxed)
    }
}

/// El archivo de una zona. La privada que todavía no se escribe lo mapea a él.
#[derive(Clone)]
pub struct Fuente {
    pub abierto: Arc<Abierto>,
    pub objeto: Arc<Objeto>,
    /// Del inicio de la zona, en el archivo.
    pub desplazamiento: u64,
}

#[derive(Clone)]
pub struct Zona {
    pub inicio: u64,
    pub fin: u64,
    /// Lo que pidió el programa (`prot::*`).
    pub permisos: u32,
    /// Lo más que le puede dar `mprotect`.
    pub maximos: u32,
    pub clase: u32,
    pub objeto: Arc<Objeto>,
    pub desplazamiento: u64,
    /// El objeto es solo de esta zona (anónima privada, o la copia de un
    /// archivo): escribir en él no lo ve nadie más.
    pub propia: bool,
    pub fuente: Option<Fuente>,
    pub nombre: Option<Arc<str>>,
    /// Mapeos del núcleo con que se armó, para volver a juntarlos.
    pub trozos: u32,
}

impl Zona {
    pub fn largo(&self) -> u64 {
        self.fin - self.inicio
    }

    pub fn es(&self, c: u32) -> bool {
        self.clase & c != 0
    }

    pub fn privada(&self) -> bool {
        !self.es(clase::COMPARTIDA)
    }

    /// Anónima privada.
    pub fn anonima(&self) -> bool {
        self.privada() && self.propia && self.fuente.is_none()
    }

    /// Pide escribir y ejecutar a la vez: alterna por páginas.
    pub fn alterna(&self) -> bool {
        self.permisos & (prot::ESCRIBIR | prot::EJECUTAR) == prot::ESCRIBIR | prot::EJECUTAR
    }

    /// Desplazamiento de `dir` en el objeto.
    pub fn en_objeto(&self, dir: u64) -> u64 {
        self.desplazamiento + (dir - self.inicio)
    }

    /// Se queda con `[inicio, dir)` y devuelve `[dir, fin)`.
    pub fn cortar(&mut self, dir: u64) -> Zona {
        let mut alta = self.clone();
        alta.inicio = dir;
        alta.desplazamiento += dir - self.inicio;
        if let Some(f) = &mut alta.fuente {
            f.desplazamiento += dir - self.inicio;
        }
        self.fin = dir;
        alta
    }

    /// `otra`, que empieza donde esta acaba, es la misma cosa.
    fn sigue(&self, otra: &Zona) -> bool {
        self.fin == otra.inicio
            && self.permisos == otra.permisos
            && self.maximos == otra.maximos
            && self.clase == otra.clase
            && self.propia == otra.propia
            && Arc::ptr_eq(&self.objeto, &otra.objeto)
            && self.desplazamiento + self.largo() == otra.desplazamiento
            && self.nombre == otra.nombre
            && match (&self.fuente, &otra.fuente) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(&a.abierto, &b.abierto) && a.desplazamiento + self.largo() == b.desplazamiento,
                _ => false,
            }
    }
}

/// Mapa de zonas de un programa.
pub struct Zonas {
    mapa: BTreeMap<u64, Zona>,
    /// Desde dónde, hacia abajo, se reparten las direcciones.
    pub base: u64,
    /// Por dónde va el reparto y el hueco más grande que quedó arriba.
    pista: u64,
    hueco_mayor: u64,
    pub monticulo_inicio: u64,
    pub monticulo_fin: u64,
    /// Bytes mapeados, privados escribibles y fijados.
    pub total: u64,
    pub datos: u64,
    pub fijados: u64,
    /// `mlockall(MCL_FUTURE)`.
    pub fijar_nuevas: bool,
    /// Páginas que cambiaron hace poco entre escribir y ejecutar: página,
    /// cuándo y cuántas veces seguidas.
    pub alternadas: [(u64, i64, u32); 8],
    /// Archivos de zonas que ya no están (`EspacioLinux::soltar_archivos`).
    pub por_soltar: Vec<Fuente>,
}

impl Default for Zonas {
    fn default() -> Zonas {
        Zonas {
            mapa: BTreeMap::new(),
            base: TOPE,
            pista: TOPE,
            hueco_mayor: 0,
            monticulo_inicio: 0,
            monticulo_fin: 0,
            total: 0,
            datos: 0,
            fijados: 0,
            fijar_nuevas: false,
            alternadas: [(0, 0, 0); 8],
            por_soltar: Vec::new(),
        }
    }
}

impl Zonas {
    pub fn fijar_base(&mut self, base: u64) {
        self.base = base;
        self.pista = base;
        self.hueco_mayor = 0;
    }

    /// Copia para `fork`, sin zonas.
    pub fn heredar(&self) -> Zonas {
        Zonas {
            base: self.base,
            pista: self.base,
            monticulo_inicio: self.monticulo_inicio,
            monticulo_fin: self.monticulo_fin,
            ..Zonas::default()
        }
    }

    pub fn todas(&self) -> impl Iterator<Item = &Zona> {
        self.mapa.values()
    }

    pub fn cuantas(&self) -> usize {
        self.mapa.len()
    }

    /// La zona que contiene `dir`.
    pub fn buscar(&self, dir: u64) -> Option<&Zona> {
        self.mapa.range(..=dir).next_back().map(|(_, z)| z).filter(|z| dir < z.fin)
    }

    /// La primera que empieza después de `dir`.
    pub fn siguiente(&self, dir: u64) -> Option<&Zona> {
        self.mapa.range(dir.saturating_add(1)..).next().map(|(_, z)| z)
    }

    /// La última que acaba en `dir` o antes.
    pub fn anterior(&self, dir: u64) -> Option<&Zona> {
        self.mapa.range(..dir).next_back().map(|(_, z)| z).filter(|z| z.fin <= dir)
    }

    /// Las que tocan `[a, b)`, en orden.
    pub fn en(&self, a: u64, b: u64) -> impl Iterator<Item = &Zona> {
        let desde = self.buscar(a).map_or(a, |z| z.inicio);
        self.mapa.range(desde..b.max(desde)).map(|(_, z)| z)
    }

    pub fn libre(&self, a: u64, b: u64) -> bool {
        self.en(a, b).next().is_none()
    }

    /// `[a, b)` está cubierto sin huecos.
    pub fn cubierto(&self, a: u64, b: u64) -> bool {
        let mut hasta = a;
        for z in self.en(a, b) {
            if z.inicio > hasta {
                return false;
            }
            hasta = z.fin;
        }
        hasta >= b
    }

    fn sumar(&mut self, z: &Zona, poner: bool) {
        let l = z.largo();
        let datos = if z.privada() && z.permisos & prot::ESCRIBIR != 0 && !z.es(clase::CRECE) { l } else { 0 };
        let fijados = if z.es(clase::FIJADA) { l } else { 0 };
        if poner {
            self.total += l;
            self.datos += datos;
            self.fijados += fijados;
        } else {
            self.total -= l;
            self.datos -= datos;
            self.fijados -= fijados;
        }
    }

    fn poner(&mut self, z: Zona) {
        self.sumar(&z, true);
        self.mapa.insert(z.inicio, z);
    }

    fn quitar_una(&mut self, inicio: u64) -> Option<Zona> {
        let z = self.mapa.remove(&inicio)?;
        self.sumar(&z, false);
        Some(z)
    }

    /// Parte la zona que contiene `dir` para que una empiece ahí.
    pub fn partir(&mut self, dir: u64) {
        let Some(inicio) = self.buscar(dir).map(|z| z.inicio).filter(|i| *i != dir) else {
            return;
        };
        if let Some(mut z) = self.quitar_una(inicio) {
            let alta = z.cortar(dir);
            self.poner(z);
            self.poner(alta);
        }
    }

    /// Pone una zona en un lugar libre y la junta con sus vecinas si son lo
    /// mismo. Devuelve dónde empieza la que quedó.
    pub fn agregar(&mut self, mut z: Zona) -> u64 {
        if let Some(baja) = self.anterior(z.inicio).filter(|b| b.sigue(&z)).map(|b| b.inicio)
            && let Some(mut b) = self.quitar_una(baja)
        {
            b.fin = z.fin;
            b.trozos = b.trozos.saturating_add(z.trozos);
            z = b;
        }
        if let Some(alta) = self.mapa.get(&z.fin).filter(|a| z.sigue(a)).map(|a| a.inicio)
            && let Some(a) = self.quitar_una(alta)
        {
            z.fin = a.fin;
            z.trozos = z.trozos.saturating_add(a.trozos);
        }
        let inicio = z.inicio;
        self.poner(z);
        inicio
    }

    /// Saca las zonas de `[a, b)`, partidas en los bordes.
    pub fn sacar(&mut self, a: u64, b: u64) -> Vec<Zona> {
        self.partir(a);
        self.partir(b);
        let cuales: Vec<u64> = self.en(a, b).map(|z| z.inicio).collect();
        let v: Vec<Zona> = cuales.into_iter().filter_map(|i| self.quitar_una(i)).collect();
        if !v.is_empty() {
            // El hueco nuevo se vuelve a mirar en el siguiente reparto.
            let arriba = self.siguiente(a).map_or(self.base, |z| z.inicio);
            self.pista = self.pista.max(arriba.min(self.base));
        }
        v
    }

    /// Cambia las zonas de `[a, b)`, que se parten en los bordes y se vuelven
    /// a juntar con las que queden iguales.
    pub fn cambiar(&mut self, a: u64, b: u64, mut f: impl FnMut(&mut Zona)) {
        self.partir(a);
        self.partir(b);
        let cuales: Vec<u64> = self.en(a, b).map(|z| z.inicio).collect();
        for i in cuales {
            if let Some(mut z) = self.quitar_una(i) {
                f(&mut z);
                self.agregar(z);
            }
        }
    }

    /// Dónde empieza lo que no se puede tocar de `z`: su inicio, o su guarda.
    fn piso(z: &Zona) -> u64 {
        if z.es(clase::CRECE) { z.inicio.saturating_sub(GUARDA_PILA) } else { z.inicio }
    }

    /// Un hueco de `largo` bytes, de arriba hacia abajo desde la base; si no
    /// lo hay debajo, encima de ella. `techo`: ninguna dirección lo pasa.
    pub fn hueco(&mut self, largo: u64, techo: Option<u64>) -> Res<u64> {
        if let Some(techo) = techo {
            return self.bajar(techo, largo).0.ok_or(Errno::ENOMEM);
        }
        if largo <= self.hueco_mayor {
            self.pista = self.base;
            self.hueco_mayor = 0;
        }
        let (dir, salteado) = self.bajar(self.pista, largo);
        if let Some(d) = dir {
            self.hueco_mayor = self.hueco_mayor.max(salteado);
            self.pista = d;
            return Ok(d);
        }
        self.bajar(self.base, largo).0.or_else(|| self.bajar(TOPE, largo).0).ok_or(Errno::ENOMEM)
    }

    /// El primer hueco de `largo` bajando desde `techo`, y el mayor de los
    /// que no alcanzaron.
    fn bajar(&self, techo: u64, largo: u64) -> (Option<u64>, u64) {
        let mut salteado = 0;
        for (piso, fin) in usuario::TRAMOS.into_iter().rev().filter(|t| t.0 < techo) {
            let (dir, mayor) = self.bajar_en(piso.max(MINIMA), techo.min(fin), largo);
            if dir.is_some() {
                return (dir, salteado.max(mayor));
            }
            salteado = salteado.max(mayor);
        }
        (None, salteado)
    }

    /// Como `bajar`, sin pasar de `piso`.
    fn bajar_en(&self, piso: u64, techo: u64, largo: u64) -> (Option<u64>, u64) {
        let mut arriba = techo;
        // La que empieza en el techo o después puede tener su guarda debajo.
        if let Some(z) = self.siguiente(techo.saturating_sub(1)) {
            arriba = arriba.min(Self::piso(z));
        }
        let mut salteado = 0;
        for z in self.mapa.range(..techo).rev().map(|(_, z)| z).take_while(|z| z.fin > piso) {
            let hueco = arriba.saturating_sub(z.fin);
            if hueco >= largo {
                return (Some(arriba - largo), salteado);
            }
            salteado = salteado.max(hueco);
            arriba = arriba.min(Self::piso(z));
        }
        match arriba.checked_sub(largo) {
            Some(d) if d >= piso => (Some(d), salteado),
            _ => (None, salteado.max(arriba.saturating_sub(piso))),
        }
    }

    /// Los desplazamientos `[desde, desde + largo)` de `objeto` no los usa
    /// ninguna zona fuera de `[a, b)`.
    pub fn sin_usar(&self, objeto: &Arc<Objeto>, desde: u64, largo: u64, a: u64, b: u64) -> bool {
        let hasta = desde.saturating_add(largo);
        self.mapa.values().filter(|z| Arc::ptr_eq(&z.objeto, objeto) && !(z.inicio >= a && z.fin <= b)).all(|z| {
            z.desplazamiento + z.largo() <= desde || z.desplazamiento >= hasta
        })
    }
}
