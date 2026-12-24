//! El volumen montado: su estado en memoria, la capa de bloques (lectura con
//! caché, escritura de metadatos por transacciones) y el acceso a las
//! estructuras fijas del formato (superbloque, descriptores de grupo, nodos).
//!
//! # Cómo se escribe
//!
//! - Los **metadatos** (superbloque, descriptores, mapas de bits, tabla de
//!   nodos, bloques de directorio, de extents, de indirectos y de atributos) se
//!   modifican en memoria dentro de la transacción en curso (`sucios`). Al
//!   confirmar, si el volumen tiene diario, los bloques viajan por él (ver
//!   `diario.rs`); si no, se escriben directo en orden de bloque.
//! - Los **datos** de los archivos se escriben directo en el aparato, antes de
//!   confirmar la transacción que los vuelve alcanzables (modo ordenado).
//! - Una operación del rasgo `SistemaArchivos` es atómica: si falla a medias, el
//!   volumen vuelve a como estaba antes de ella (`atomico`).

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::{Credencial, ErrorArchivos, Tiempo};
use comun::bloques::AparatoBloques;

use crate::crc::{crc16, crc32c};
use crate::diario::Diario;
use crate::formato::*;
use crate::huerfanos::EstadoHuerfanos;

pub(crate) type R<T> = Result<T, ErrorArchivos>;

/// Lee bloques del formato (de `tb` bytes) de un aparato de bloques de `td` bytes.
fn dev_leer(dev: &mut dyn AparatoBloques, td: usize, tb: usize, bloque: u64, destino: &mut [u8]) -> R<()> {
    if td <= tb {
        let ratio = (tb / td) as u64;
        dev.leer(bloque * ratio, destino)?;
    } else {
        let desde = bloque * tb as u64;
        let td = td as u64;
        let ini = desde / td;
        let fin = (desde + destino.len() as u64).div_ceil(td);
        let mut tmp = vec![0u8; ((fin - ini) * td) as usize];
        dev.leer(ini, &mut tmp)?;
        let o = (desde - ini * td) as usize;
        destino.copy_from_slice(&tmp[o..o + destino.len()]);
    }
    Ok(())
}

/// Escribe bloques del formato en un aparato de bloques de `td` bytes.
fn dev_escribir(dev: &mut dyn AparatoBloques, td: usize, tb: usize, bloque: u64, origen: &[u8]) -> R<()> {
    if td <= tb {
        let ratio = (tb / td) as u64;
        dev.escribir(bloque * ratio, origen)?;
    } else {
        let desde = bloque * tb as u64;
        let td = td as u64;
        let ini = desde / td;
        let fin = (desde + origen.len() as u64).div_ceil(td);
        let mut tmp = vec![0u8; ((fin - ini) * td) as usize];
        dev.leer(ini, &mut tmp)?;
        let o = (desde - ini * td) as usize;
        tmp[o..o + origen.len()].copy_from_slice(origen);
        dev.escribir(ini, &tmp)?;
    }
    Ok(())
}

/// Geometría del volumen, calculada al montar.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Geo {
    pub tb: usize,
    pub grupos: u32,
    pub bpg: u32,
    pub ipg: u32,
    pub primer_bloque: u64,
    pub bloques: u64,
    pub inodos: u32,
    pub tam_inodo: usize,
    pub tam_desc: usize,
    pub desc_por_bloque: u32,
    pub primer_ino: u32,
    /// Bloques de la tabla de nodos de cada grupo.
    pub itb: u64,
    /// Cantidad de bloques de descriptores.
    pub bloques_gdt: u32,
    pub primer_meta_bg: u32,
    /// Grupos por flex_bg (1 si no hay).
    pub flex: u32,
}

/// Lo que dice el volumen que tiene, ya decidido.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Rasgos {
    pub csum: bool,
    pub csum_gdt: bool,
    pub es64: bool,
    pub extents: bool,
    pub flex_bg: bool,
    pub meta_bg: bool,
    pub tipo_entrada: bool,
    pub indice_dir: bool,
    pub datos_en_linea: bool,
    pub archivo_grande: bool,
    pub enorme: bool,
    pub enlaces_dir: bool,
    pub dir_grande: bool,
    pub disperso: bool,
    pub sparse2: bool,
    pub semilla_csum: bool,
    pub archivo_huerfanos: bool,
    pub diario: bool,
    pub atributos_ext: bool,
}

/// Descriptor de grupo ya interpretado.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Gd {
    pub bm_bloques: u64,
    pub bm_inodos: u64,
    pub tabla: u64,
    pub libres_bloques: u32,
    pub libres_inodos: u32,
    pub dirs: u32,
    pub banderas: u16,
    pub sin_usar: u32,
    pub csum_bm_bloques: u32,
    pub csum_bm_inodos: u32,
}

/// Cuánto se lee de una vez cuando se sabe que lo que sigue también es
/// metadato: un pedido a un aparato lento cuesta casi lo mismo por uno que por
/// ocho bloques.
const ADELANTO: usize = 32 << 10;

/// Un bloque de metadatos limpio.
struct EnCache {
    datos: Vec<u8>,
    uso: u64,
    /// La última suma calculada sobre estos bytes: (semilla, largo, suma).
    suma: Option<(u32, usize, u32)>,
}

/// Caché de bloques de metadatos limpios (los sucios viven en `sucios`, y un
/// bloque nunca está en los dos sitios).
pub(crate) struct Cache {
    mapa: BTreeMap<u64, EnCache>,
    tick: u64,
    maximo: usize,
}

impl Cache {
    fn nueva(tb: usize) -> Cache {
        Cache { mapa: BTreeMap::new(), tick: 0, maximo: ((32 << 20) / tb).max(512) }
    }

    /// Si el bloque está; lo cuenta como usado.
    fn tocar(&mut self, b: u64) -> bool {
        self.tick += 1;
        match self.mapa.get_mut(&b) {
            Some(e) => {
                e.uso = self.tick;
                true
            }
            None => false,
        }
    }

    pub(crate) fn poner(&mut self, b: u64, datos: Vec<u8>) {
        self.tick += 1;
        self.mapa.insert(b, EnCache { datos, uso: self.tick, suma: None });
        if self.mapa.len() > self.maximo {
            let mut usos: Vec<(u64, u64)> = self.mapa.iter().map(|(&k, v)| (v.uso, k)).collect();
            usos.sort_unstable();
            for &(_, k) in usos.iter().take(self.maximo / 4) {
                self.mapa.remove(&k);
            }
        }
    }

    pub(crate) fn quitar(&mut self, b: u64) {
        self.mapa.remove(&b);
    }

    pub(crate) fn limpiar(&mut self) {
        self.mapa.clear();
    }

    pub(crate) fn reiniciar(&mut self, tb: usize) {
        *self = Cache::nueva(tb);
    }

    pub(crate) fn quitar_rango(&mut self, a: u64, z: u64) {
        if self.mapa.is_empty() {
            return;
        }
        let claves: Vec<u64> = self.mapa.range(a..z).map(|(&k, _)| k).collect();
        for k in claves {
            self.mapa.remove(&k);
        }
    }
}

/// Lo que hay que restaurar si una operación falla a medias.
pub(crate) struct Instantanea {
    libres_bloques: u64,
    libres_inodos: u64,
    sb: Vec<u8>,
    huerfanos: EstadoHuerfanos,
}

pub struct Volumen<B: AparatoBloques> {
    pub(crate) disp: B,
    /// El aparato del diario, si está aparte, y su tamaño de bloque.
    pub(crate) diario_dev: Option<Box<dyn AparatoBloques>>,
    pub(crate) tb_diario: usize,
    pub(crate) tb: usize,
    pub(crate) tb_disp: usize,
    pub(crate) sb: Vec<u8>,
    pub(crate) g: Geo,
    pub(crate) r: Rasgos,
    /// Semilla de las sumas de comprobación (`crc32c(!0, uuid)` o la guardada).
    pub(crate) semilla: u32,
    pub(crate) hora: Tiempo,
    pub(crate) solo_lectura: bool,
    pub(crate) motivo: Option<String>,
    pub(crate) avisos: Vec<String>,
    pub(crate) no_actualizar_acceso: bool,
    pub(crate) cache: Cache,
    pub(crate) sucios: BTreeMap<u64, Vec<u8>>,
    pub(crate) deshacer: Option<BTreeMap<u64, Option<Vec<u8>>>>,
    /// El estado al que se vuelve junto con `deshacer`.
    pub(crate) punto: Option<Instantanea>,
    pub(crate) revocados: BTreeSet<u64>,
    /// Nodos que cambiaron en la transacción en curso. Toda operación escribe
    /// los nodos que toca, así que lo de un nodo que no está aquí ya se confirmó.
    pub(crate) por_confirmar: BTreeSet<u32>,
    /// Bloques liberados en la transacción en curso: no se reasignan hasta
    /// confirmarla (si no, una caída podría dejar datos ajenos en un archivo).
    pub(crate) liberados: BTreeMap<u64, u64>,
    /// La última búsqueda de bloques falló habiendo `liberados`: confirmando la
    /// transacción puede que quepa (E-290).
    pub(crate) espera_confirmar: bool,
    /// Directorio que la operación en curso achicó sin terminar de liberar lo
    /// que le sobra: queda de huérfano y se termina al cerrarla.
    pub(crate) cola_pendiente: Option<u32>,
    /// Bloques del diario reproducidos solo en memoria (montaje de solo
    /// lectura con diario pendiente).
    pub(crate) superposicion: BTreeMap<u64, Vec<u8>>,
    pub(crate) datos_pendientes: bool,
    /// Zonas fijas del sistema (superbloque, descriptores, mapas, tablas de
    /// nodos): un archivo nunca puede apuntar adentro.
    pub(crate) zonas: Vec<(u64, u64)>,
    pub(crate) libres_bloques: u64,
    pub(crate) libres_inodos: u64,
    pub(crate) diario: Option<Diario>,
    pub(crate) huerfanos: EstadoHuerfanos,
    pub(crate) abortado: bool,
    pub(crate) detalle_dano: Option<String>,
    pub(crate) contador_generacion: u32,
    /// Hasta cuántos bloques sucios se acumulan antes de confirmar.
    pub(crate) umbral: usize,
    pub(crate) contador_diario: u64,
    /// Quién pide las operaciones: decide si puede usar los bloques reservados.
    pub(crate) credencial: Option<Credencial>,
    /// Directorio con índice en el que se vienen vaciando hojas: (nodo, cuántas).
    pub(crate) dir_vacios: (u32, u32),
    /// Se está reproduciendo algo solo en memoria (montaje de solo lectura):
    /// nada puede escribirse directo en el medio.
    pub(crate) solo_memoria: bool,
    /// Operaciones internas del propio volumen (reproducciones): pueden usar los
    /// bloques reservados.
    pub(crate) uso_interno: bool,
}

impl<B: AparatoBloques> Volumen<B> {
    /// Un volumen sin interpretar todavía: `interpretar_sb` completa el resto.
    pub(crate) fn crudo(disp: B, tb_disp: usize, sb: Vec<u8>) -> Volumen<B> {
        Volumen {
            disp,
            diario_dev: None,
            tb_diario: 1024,
            tb: 1024,
            tb_disp,
            sb,
            g: Geo {
                tb: 1024,
                grupos: 0,
                bpg: 0,
                ipg: 0,
                primer_bloque: 0,
                bloques: 0,
                inodos: 0,
                tam_inodo: 128,
                tam_desc: 32,
                desc_por_bloque: 32,
                primer_ino: 11,
                itb: 0,
                bloques_gdt: 0,
                primer_meta_bg: 0,
                flex: 1,
            },
            r: Rasgos::default(),
            semilla: 0,
            hora: Tiempo::ORIGEN,
            solo_lectura: true,
            motivo: None,
            avisos: Vec::new(),
            no_actualizar_acceso: false,
            cache: Cache::nueva(1024),
            sucios: BTreeMap::new(),
            deshacer: None,
            punto: None,
            revocados: BTreeSet::new(),
            por_confirmar: BTreeSet::new(),
            liberados: BTreeMap::new(),
            espera_confirmar: false,
            cola_pendiente: None,
            superposicion: BTreeMap::new(),
            datos_pendientes: false,
            zonas: Vec::new(),
            libres_bloques: 0,
            libres_inodos: 0,
            diario: None,
            huerfanos: EstadoHuerfanos::default(),
            abortado: false,
            detalle_dano: None,
            contador_generacion: 0x1234_5678,
            umbral: 256,
            contador_diario: 0,
            credencial: None,
            dir_vacios: (0, 0),
            solo_memoria: false,
            uso_interno: false,
        }
    }

    // -----------------------------------------------------------------------
    // Errores con detalle (D-035)
    // -----------------------------------------------------------------------

    /// Un volumen dañado: qué estructura, en qué bloque, qué se esperaba y qué
    /// se encontró. El detalle completo queda en `detalle_dano()`.
    pub(crate) fn dano(&mut self, estructura: &'static str, bloque: u64, esperado: u64, encontrado: u64) -> ErrorArchivos {
        self.detalle_dano = Some(format!(
            "{}: en el bloque {} se esperaba {:#x} y se encontró {:#x}",
            estructura, bloque, esperado, encontrado
        ));
        ErrorArchivos::Corrupto { texto: estructura, numero: bloque }
    }

    pub(crate) fn dano_texto(&mut self, estructura: &'static str, numero: u64, detalle: String) -> ErrorArchivos {
        self.detalle_dano = Some(format!("{}: {}", estructura, detalle));
        ErrorArchivos::Corrupto { texto: estructura, numero }
    }

    /// El detalle completo del último daño encontrado, si lo hubo.
    pub fn detalle_dano(&self) -> Option<&str> {
        self.detalle_dano.as_deref()
    }

    // -----------------------------------------------------------------------
    // Aparato
    // -----------------------------------------------------------------------

    pub(crate) fn io_leer(&mut self, bloque: u64, destino: &mut [u8]) -> R<()> {
        dev_leer(&mut self.disp, self.tb_disp, self.tb, bloque, destino)
    }

    pub(crate) fn io_escribir(&mut self, bloque: u64, origen: &[u8]) -> R<()> {
        dev_escribir(&mut self.disp, self.tb_disp, self.tb, bloque, origen)
    }

    /// Escribe en su lugar un bloque que el diario ya tiene confirmado: puede
    /// llegar al medio en cualquier momento antes del punto de control.
    pub(crate) fn io_colocar(&mut self, bloque: u64, origen: &[u8]) -> R<()> {
        if self.tb_disp > self.tb {
            return self.io_escribir(bloque, origen);
        }
        self.disp.escribir_despues(bloque * (self.tb / self.tb_disp) as u64, origen)?;
        Ok(())
    }

    /// Lee un bloque del aparato del diario externo.
    pub(crate) fn io_leer_diario(&mut self, bloque: u64, destino: &mut [u8]) -> R<()> {
        match self.diario_dev.as_mut() {
            Some(j) => dev_leer(&mut **j, self.tb_diario, self.tb, bloque, destino),
            None => Err(ErrorArchivos::NoSoportado),
        }
    }

    /// Escribe un bloque en el aparato del diario externo.
    pub(crate) fn io_escribir_diario(&mut self, bloque: u64, origen: &[u8]) -> R<()> {
        match self.diario_dev.as_mut() {
            Some(j) => dev_escribir(&mut **j, self.tb_diario, self.tb, bloque, origen),
            None => Err(ErrorArchivos::NoSoportado),
        }
    }

    /// Vacía los aparatos: lo escrito antes queda en el medio. Con un diario
    /// externo se vacían los dos (el orden entre los dos lo da quien llama).
    pub(crate) fn io_vaciar(&mut self) -> R<()> {
        if let Some(j) = self.diario_dev.as_mut() {
            j.vaciar()?;
        }
        self.disp.vaciar()?;
        Ok(())
    }

    /// Como `io_vaciar`, y también lo que se puso con `io_colocar`.
    pub(crate) fn io_asentar(&mut self) -> R<()> {
        if let Some(j) = self.diario_dev.as_mut() {
            j.vaciar()?;
        }
        self.disp.asentar()?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Metadatos
    // -----------------------------------------------------------------------

    /// Lee un bloque de metadatos (lo último que se escribió, aunque esté en
    /// una transacción sin confirmar). Quien solo lo mira usa `traer` y `ver`,
    /// que no lo copian.
    pub(crate) fn meta(&mut self, b: u64) -> R<Vec<u8>> {
        self.traer(b)?;
        Ok(self.ver(b).to_vec())
    }

    /// Bloques que se leen juntos (ver `ADELANTO`).
    pub(crate) fn adelanto(&self) -> u64 {
        (ADELANTO / self.tb).max(1) as u64
    }

    /// Si el bloque de metadatos ya está en memoria.
    pub(crate) fn en_memoria(&self, b: u64) -> bool {
        self.sucios.contains_key(&b) || self.superposicion.contains_key(&b) || self.cache.mapa.contains_key(&b)
    }

    /// Deja en memoria un bloque de metadatos, para mirarlo con `ver`.
    pub(crate) fn traer(&mut self, b: u64) -> R<()> {
        self.traer_seguidos(b, 1)
    }

    /// Como `traer`, sabiendo que los `seguidos` bloques desde `b` son de la
    /// misma estructura: si hay que ir al aparato vienen juntos. En las zonas
    /// fijas (descriptores, mapas de bits, tablas de nodos) todo es metadato y
    /// viene siempre la ventana de `adelanto` bloques donde cae `b`.
    pub(crate) fn traer_seguidos(&mut self, b: u64, seguidos: u64) -> R<()> {
        if b >= self.g.bloques {
            return Err(self.dano("bloque de metadatos fuera del volumen", b, self.g.bloques, b));
        }
        if self.sucios.contains_key(&b) || self.superposicion.contains_key(&b) || self.cache.tocar(b) {
            return Ok(());
        }
        let (mut ini, mut fin) = (b, b + seguidos.max(1));
        if let Some((a, z)) = self.zona_de(b) {
            let ventana = self.adelanto();
            let base = b - b % ventana;
            ini = base.max(a);
            fin = (base + ventana).min(z);
        }
        let tb = self.tb;
        let mut d = vec![0u8; (fin - ini) as usize * tb];
        if fin - ini == 1 || self.io_leer(ini, &mut d).is_err() {
            // Uno solo, o alguno de los otros no se deja leer: solo el pedido.
            d.truncate(tb);
            self.io_leer(b, &mut d)?;
            self.cache.poner(b, d);
            return Ok(());
        }
        for (x, trozo) in (ini..fin).zip(d.chunks_exact(tb)) {
            // De lo que ya está en memoria, el aparato puede tener una versión vieja.
            if !self.en_memoria(x) {
                self.cache.poner(x, trozo.to_vec());
            }
        }
        Ok(())
    }

    /// Los bytes de un bloque de metadatos que se acaba de `traer`.
    pub(crate) fn ver(&self, b: u64) -> &[u8] {
        self.sucios
            .get(&b)
            .or_else(|| self.superposicion.get(&b))
            .or_else(|| self.cache.mapa.get(&b).map(|e| &e.datos))
            .expect("bloque de metadatos sin traer")
    }

    /// `crc32c` de los primeros `largo` bytes de un bloque que se acaba de
    /// `traer`. Mientras el bloque siga limpio en memoria no se vuelve a
    /// calcular; quien llama compara siempre.
    pub(crate) fn crc_meta(&mut self, b: u64, semilla: u32, largo: usize) -> u32 {
        if let Some((s, l, c)) = self.cache.mapa.get(&b).and_then(|e| e.suma)
            && s == semilla
            && l == largo
        {
            return c;
        }
        let c = crc32c(semilla, &self.ver(b)[..largo]);
        if let Some(e) = self.cache.mapa.get_mut(&b) {
            e.suma = Some((semilla, largo, c));
        }
        c
    }

    /// Deja un bloque de metadatos modificado en la transacción en curso.
    pub(crate) fn poner_meta(&mut self, b: u64, datos: Vec<u8>) {
        debug_assert_eq!(datos.len(), self.tb);
        if let Some(u) = self.deshacer.as_mut() {
            if !u.contains_key(&b) {
                let previo = self.sucios.get(&b).cloned();
                u.insert(b, previo);
            }
        }
        self.cache.quitar(b);
        self.revocados.remove(&b);
        self.sucios.insert(b, datos);
    }

    /// Un bloque que era de metadatos se libera: no hace falta escribirlo y,
    /// si el diario ya lo tiene, hay que revocarlo para que una reproducción
    /// no lo vuelva a poner encima de datos nuevos.
    pub(crate) fn olvidar_meta(&mut self, b: u64) {
        if let Some(u) = self.deshacer.as_mut() {
            if !u.contains_key(&b) {
                let previo = self.sucios.get(&b).cloned();
                u.insert(b, previo);
            }
        }
        self.sucios.remove(&b);
        self.cache.quitar(b);
        self.superposicion.remove(&b);
        if self.diario.is_some() {
            self.revocados.insert(b);
        }
    }

    /// Escribe datos de un archivo directo en el aparato.
    pub(crate) fn escribir_datos(&mut self, b: u64, origen: &[u8]) -> R<()> {
        self.cache.quitar_rango(b, b + (origen.len() / self.tb) as u64);
        self.datos_pendientes = true;
        self.io_escribir(b, origen)
    }

    pub(crate) fn leer_datos(&mut self, b: u64, destino: &mut [u8]) -> R<()> {
        // Lo que está en la transacción o en la reproducción en memoria (un
        // enlace simbólico largo, por ejemplo) sale de ahí; lo demás, de una
        // sola lectura por tramo.
        let tb = self.tb;
        let fin = b + (destino.len() / tb) as u64;
        let mut x = b;
        while x < fin {
            let sucio = self.sucios.range(x..fin).next().map(|(&k, _)| k);
            let superpuesto = self.superposicion.range(x..fin).next().map(|(&k, _)| k);
            let hasta = sucio.unwrap_or(fin).min(superpuesto.unwrap_or(fin));
            if hasta > x {
                self.io_leer(x, &mut destino[(x - b) as usize * tb..(hasta - b) as usize * tb])?;
            }
            if let Some(d) = self.sucios.get(&hasta).or_else(|| self.superposicion.get(&hasta))
                && hasta < fin
            {
                let o = (hasta - b) as usize * tb;
                destino[o..o + tb].copy_from_slice(d);
            }
            x = hasta + 1;
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Atomicidad de las operaciones
    // -----------------------------------------------------------------------

    pub(crate) fn instantanea(&self) -> Instantanea {
        Instantanea {
            libres_bloques: self.libres_bloques,
            libres_inodos: self.libres_inodos,
            sb: self.sb.clone(),
            huerfanos: self.huerfanos.clone(),
        }
    }

    pub(crate) fn revertir(&mut self, u: Option<BTreeMap<u64, Option<Vec<u8>>>>, s: Instantanea) {
        if let Some(u) = u {
            for (b, previo) in u {
                self.cache.quitar(b);
                // Si la operación lo había liberado, vuelve a tener dueño:
                // revocarlo haría que una reproducción se saltara su última
                // versión. (Uno liberado antes de ella no pudo tocarlo.)
                self.revocados.remove(&b);
                match previo {
                    Some(d) => {
                        self.sucios.insert(b, d);
                    }
                    None => {
                        self.sucios.remove(&b);
                    }
                }
            }
        }
        self.libres_bloques = s.libres_bloques;
        self.libres_inodos = s.libres_inodos;
        self.sb = s.sb;
        self.huerfanos = s.huerfanos;
    }

    /// Corre `f` como una operación atómica: o queda toda, o no queda nada.
    ///
    /// Si no hubo lugar pero hay bloques liberados que esperan la confirmación,
    /// con la operación ya deshecha se confirma y se corre entera otra vez, una
    /// sola (E-290). Por eso `f` lee del volumen todo lo que cambia. De las que
    /// confirman a medias (`paso_intermedio`), solo escribir pide bloques
    /// después, y repetirla pone los mismos datos en el mismo lugar.
    pub(crate) fn atomico<T>(&mut self, f: impl Fn(&mut Self) -> R<T>) -> R<T> {
        if self.solo_lectura {
            return Err(ErrorArchivos::SoloLectura);
        }
        let v = match self.intentar(&f) {
            // Un fallo al confirmar deja el volumen de solo lectura: ahí no se repite.
            Err(ErrorArchivos::SinEspacio) if self.espera_confirmar && !self.solo_lectura => {
                self.confirmar()?;
                self.intentar(&f)?
            }
            r => r?,
        };
        if let Some(n) = self.cola_pendiente.take() {
            self.soltar_cola(n)?;
        }
        Ok(v)
    }

    /// Libera lo que le sobra a un directorio que una operación ya terminada
    /// dejó achicado y de huérfano.
    fn soltar_cola(&mut self, n: u32) -> R<()> {
        match self.intentar(&|s: &mut Self| s.terminar_de_liberar(n)) {
            Err(e) if !self.solo_lectura => {
                // La operación ya está hecha entera; el directorio sigue de
                // huérfano y el próximo montaje termina de liberarlo.
                let detalle = format!("no se terminó de liberar lo que le sobra al directorio {}: {:?}", n, e);
                self.avisos.push(detalle);
                Ok(())
            }
            r => r,
        }
    }

    fn intentar<T>(&mut self, f: &impl Fn(&mut Self) -> R<T>) -> R<T> {
        self.espera_confirmar = false;
        self.cola_pendiente = None;
        self.punto = Some(self.instantanea());
        self.deshacer = Some(BTreeMap::new());
        let r = f(self);
        let u = self.deshacer.take();
        let punto = self.punto.take();
        match r {
            Ok(v) => {
                self.cerrar_operacion()?;
                Ok(v)
            }
            Err(e) => {
                if let Some(s) = punto {
                    self.revertir(u, s);
                }
                Err(e)
            }
        }
    }

    /// Entre dos pasos de una operación larga: confirma lo hecho (cada paso
    /// deja el volumen consistente) y empieza a registrar de nuevo.
    pub(crate) fn paso_intermedio(&mut self) -> R<()> {
        if self.uso_interno {
            // Una reproducción (commit rápido) se confirma entera o no se confirma.
            return Ok(());
        }
        self.confirmar()?;
        if self.deshacer.is_some() {
            // Lo confirmado ya no se deshace: tampoco sus cuentas.
            self.deshacer = Some(BTreeMap::new());
            self.punto = Some(self.instantanea());
        }
        Ok(())
    }

    /// Al terminar una operación: si la transacción ya es grande, se confirma.
    pub(crate) fn cerrar_operacion(&mut self) -> R<()> {
        if self.sucios.len() >= self.umbral || self.revocados.len() >= self.umbral {
            self.confirmar()?;
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Superbloque
    // -----------------------------------------------------------------------

    pub(crate) fn sb_bloque(&self) -> (u64, usize) {
        ((POS_SB / self.tb) as u64, POS_SB % self.tb)
    }

    pub(crate) fn bloques_total_sb(&self) -> u64 {
        let lo = l32(&self.sb, sb::BLOQUES_LO) as u64;
        if self.r.es64 { lo | ((l32(&self.sb, sb::BLOQUES_HI) as u64) << 32) } else { lo }
    }

    pub(crate) fn reservados_sb(&self) -> u64 {
        let lo = l32(&self.sb, sb::RESERVADOS_LO) as u64;
        if self.r.es64 { lo | ((l32(&self.sb, sb::RESERVADOS_HI) as u64) << 32) } else { lo }
    }

    /// Los bloques que solo pueden usar el dueño de la máquina y el usuario o
    /// grupo reservado del volumen (`s_def_resuid`, `s_def_resgid`).
    pub(crate) fn puede_usar_reservados(&self) -> bool {
        if self.uso_interno {
            return true;
        }
        match &self.credencial {
            None => false,
            Some(c) => {
                c.todos_los_permisos
                    || c.usuario == l16(&self.sb, sb::RESERVA_USUARIO) as u32
                    || c.es_miembro(l16(&self.sb, sb::RESERVA_GRUPO) as u32)
            }
        }
    }

    pub(crate) fn compat(&self) -> u32 {
        l32(&self.sb, sb::COMPAT)
    }
    pub(crate) fn incompat(&self) -> u32 {
        l32(&self.sb, sb::INCOMPAT)
    }
    pub(crate) fn ro_compat(&self) -> u32 {
        l32(&self.sb, sb::RO_COMPAT)
    }

    /// Calcula la suma del superbloque.
    pub(crate) fn sb_csum(&self) -> u32 {
        crc32c(0xFFFF_FFFF, &self.sb[..sb::CSUM])
    }

    /// Prepara los bytes del superbloque para escribir: contadores, hora y suma.
    fn sb_preparar(&mut self) {
        let lb = self.libres_bloques;
        e32(&mut self.sb, sb::LIBRES_LO, lb as u32);
        if self.r.es64 {
            e32(&mut self.sb, sb::LIBRES_HI, (lb >> 32) as u32);
        }
        let li = self.libres_inodos as u32;
        e32(&mut self.sb, sb::INODOS_LIBRES, li);
        if self.hora.segundos > 0 {
            e32(&mut self.sb, sb::T_ESCRITURA, self.hora.segundos as u32);
        }
        if self.r.csum {
            let c = self.sb_csum();
            e32(&mut self.sb, sb::CSUM, c);
        }
    }

    /// Deja el superbloque en la transacción en curso.
    pub(crate) fn guardar_sb(&mut self) -> R<()> {
        self.sb_preparar();
        let (b, off) = self.sb_bloque();
        let mut bloque = self.meta(b)?;
        bloque[off..off + LARGO_SB].copy_from_slice(&self.sb);
        self.poner_meta(b, bloque);
        Ok(())
    }

    /// Escribe el superbloque directo en el aparato (sin pasar por el diario):
    /// para las banderas que deben estar en el medio antes de seguir.
    pub(crate) fn escribir_sb_directo(&mut self) -> R<()> {
        self.sb_preparar();
        let (b, off) = self.sb_bloque();
        let mut bloque = vec![0u8; self.tb];
        self.io_leer(b, &mut bloque)?;
        bloque[off..off + LARGO_SB].copy_from_slice(&self.sb);
        self.io_escribir(b, &bloque)?;
        self.cache.quitar(b);
        self.sucios.remove(&b);
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Grupos
    // -----------------------------------------------------------------------

    pub(crate) fn primer_bloque_grupo(&self, g: u32) -> u64 {
        self.g.primer_bloque + g as u64 * self.g.bpg as u64
    }

    pub(crate) fn bloques_en_grupo(&self, g: u32) -> u64 {
        if g + 1 == self.g.grupos {
            self.g.bloques - self.primer_bloque_grupo(g)
        } else {
            self.g.bpg as u64
        }
    }

    pub(crate) fn grupo_de_bloque(&self, b: u64) -> u32 {
        ((b - self.g.primer_bloque) / self.g.bpg as u64) as u32
    }

    /// Si el grupo guarda una copia del superbloque y de los descriptores.
    pub(crate) fn grupo_tiene_super(&self, g: u32) -> bool {
        if g == 0 {
            return true;
        }
        if self.r.sparse2 {
            return g == l32(&self.sb, sb::RESPALDO_BG) || g == l32(&self.sb, sb::RESPALDO_BG + 4);
        }
        if !self.r.disperso {
            return true;
        }
        if g == 1 {
            return true;
        }
        if g % 2 == 0 {
            return false;
        }
        for base in [3u64, 5, 7] {
            let mut p = base;
            while p < g as u64 {
                p *= base;
            }
            if p == g as u64 {
                return true;
            }
        }
        false
    }

    fn gdt_en_grupo(&self, g: u32) -> u64 {
        // Cuántos bloques de descriptores hay en este grupo.
        let dpb = self.g.desc_por_bloque;
        let metagrupo = g / dpb;
        if !self.r.meta_bg || metagrupo < self.g.primer_meta_bg {
            if self.grupo_tiene_super(g) { self.g.bloques_gdt as u64 } else { 0 }
        } else {
            let primero = metagrupo * dpb;
            let ultimo = primero + dpb - 1;
            if g == primero || g == primero + 1 || g == ultimo { 1 } else { 0 }
        }
    }

    /// Bloques que ocupan en un grupo el superbloque y los descriptores (con
    /// los reservados para crecer).
    pub(crate) fn bloques_meta_base(&self, g: u32) -> u64 {
        let tiene = self.grupo_tiene_super(g);
        let mut n = if tiene { 1 } else { 0 };
        let dpb = self.g.desc_por_bloque;
        if !self.r.meta_bg || g / dpb < self.g.primer_meta_bg {
            if tiene {
                n += self.gdt_en_grupo(g) + l16(&self.sb, sb::RESERVADOS_GDT) as u64;
            }
        } else {
            n += self.gdt_en_grupo(g);
        }
        n
    }

    /// Dónde está el bloque `idx` de descriptores.
    pub(crate) fn loc_bloque_gdt(&self, idx: u32) -> u64 {
        if !self.r.meta_bg || idx < self.g.primer_meta_bg {
            return self.g.primer_bloque + idx as u64 + 1;
        }
        let g = idx * self.g.desc_por_bloque;
        self.primer_bloque_grupo(g) + if self.grupo_tiene_super(g) { 1 } else { 0 }
    }

    fn gd_ubicacion(&self, g: u32) -> (u64, usize) {
        let idx = g / self.g.desc_por_bloque;
        let off = (g % self.g.desc_por_bloque) as usize * self.g.tam_desc;
        (self.loc_bloque_gdt(idx), off)
    }

    pub(crate) fn gd_interpretar(&self, d: &[u8]) -> Gd {
        let hi = self.r.es64 && self.g.tam_desc >= 64;
        let m = |lo: usize, hi_off: usize, ancho: u32| -> u64 {
            if ancho == 32 {
                let a = l32(d, lo) as u64;
                if hi { a | ((l32(d, hi_off) as u64) << 32) } else { a }
            } else {
                let a = l16(d, lo) as u64;
                if hi { a | ((l16(d, hi_off) as u64) << 16) } else { a }
            }
        };
        Gd {
            bm_bloques: m(gd::BM_BLOQUES_LO, gd::BM_BLOQUES_HI, 32),
            bm_inodos: m(gd::BM_INODOS_LO, gd::BM_INODOS_HI, 32),
            tabla: m(gd::TABLA_LO, gd::TABLA_HI, 32),
            libres_bloques: m(gd::LIBRES_BLOQUES_LO, gd::LIBRES_BLOQUES_HI, 16) as u32,
            libres_inodos: m(gd::LIBRES_INODOS_LO, gd::LIBRES_INODOS_HI, 16) as u32,
            dirs: m(gd::DIRS_LO, gd::DIRS_HI, 16) as u32,
            banderas: l16(d, gd::BANDERAS),
            sin_usar: m(gd::SIN_USAR_LO, gd::SIN_USAR_HI, 16) as u32,
            csum_bm_bloques: m(gd::CSUM_BM_BLOQUES_LO, gd::CSUM_BM_BLOQUES_HI, 16) as u32,
            csum_bm_inodos: m(gd::CSUM_BM_INODOS_LO, gd::CSUM_BM_INODOS_HI, 16) as u32,
        }
    }

    fn gd_serializar(&self, x: &Gd, d: &mut [u8]) {
        let hi = self.r.es64 && self.g.tam_desc >= 64;
        e32(d, gd::BM_BLOQUES_LO, x.bm_bloques as u32);
        e32(d, gd::BM_INODOS_LO, x.bm_inodos as u32);
        e32(d, gd::TABLA_LO, x.tabla as u32);
        e16(d, gd::LIBRES_BLOQUES_LO, x.libres_bloques as u16);
        e16(d, gd::LIBRES_INODOS_LO, x.libres_inodos as u16);
        e16(d, gd::DIRS_LO, x.dirs as u16);
        e16(d, gd::BANDERAS, x.banderas);
        e16(d, gd::CSUM_BM_BLOQUES_LO, x.csum_bm_bloques as u16);
        e16(d, gd::CSUM_BM_INODOS_LO, x.csum_bm_inodos as u16);
        e16(d, gd::SIN_USAR_LO, x.sin_usar as u16);
        if hi {
            e32(d, gd::BM_BLOQUES_HI, (x.bm_bloques >> 32) as u32);
            e32(d, gd::BM_INODOS_HI, (x.bm_inodos >> 32) as u32);
            e32(d, gd::TABLA_HI, (x.tabla >> 32) as u32);
            e16(d, gd::LIBRES_BLOQUES_HI, (x.libres_bloques >> 16) as u16);
            e16(d, gd::LIBRES_INODOS_HI, (x.libres_inodos >> 16) as u16);
            e16(d, gd::DIRS_HI, (x.dirs >> 16) as u16);
            e16(d, gd::SIN_USAR_HI, (x.sin_usar >> 16) as u16);
            e16(d, gd::CSUM_BM_BLOQUES_HI, (x.csum_bm_bloques >> 16) as u16);
            e16(d, gd::CSUM_BM_INODOS_HI, (x.csum_bm_inodos >> 16) as u16);
        }
    }

    /// La suma de un descriptor de grupo, según las características.
    pub(crate) fn gd_csum(&self, grupo: u32, d: &[u8]) -> u16 {
        let tam = self.g.tam_desc;
        if self.r.csum {
            let mut c = crc32c(self.semilla, &grupo.to_le_bytes());
            c = crc32c(c, &d[..gd::CSUM]);
            c = crc32c(c, &[0, 0]);
            if tam > gd::CSUM + 2 {
                c = crc32c(c, &d[gd::CSUM + 2..tam]);
            }
            (c & 0xFFFF) as u16
        } else {
            let uuid = &self.sb[sb::UUID..sb::UUID + 16];
            let mut c = crc16(0xFFFF, uuid);
            c = crc16(c, &grupo.to_le_bytes());
            c = crc16(c, &d[..gd::CSUM]);
            if self.r.es64 && tam > gd::CSUM + 2 {
                c = crc16(c, &d[gd::CSUM + 2..tam]);
            }
            c
        }
    }

    pub(crate) fn gd_leer(&mut self, g: u32) -> R<Gd> {
        let (b, off) = self.gd_ubicacion(g);
        self.traer(b)?;
        Ok(self.gd_interpretar(&self.ver(b)[off..off + self.g.tam_desc]))
    }

    /// Escribe un descriptor de grupo (con su suma) en la transacción.
    pub(crate) fn gd_escribir(&mut self, g: u32, x: &Gd) -> R<()> {
        let (b, off) = self.gd_ubicacion(g);
        let mut bloque = self.meta(b)?;
        let tam = self.g.tam_desc;
        let mut d = bloque[off..off + tam].to_vec();
        self.gd_serializar(x, &mut d);
        if self.r.csum || self.r.csum_gdt {
            let c = self.gd_csum(g, &d);
            e16(&mut d, gd::CSUM, c);
        }
        bloque[off..off + tam].copy_from_slice(&d);
        self.poner_meta(b, bloque);
        Ok(())
    }

    /// Si el volumen lleva banderas de grupo (uninit_bg o metadata_csum).
    pub(crate) fn usa_banderas_grupo(&self) -> bool {
        self.r.csum || self.r.csum_gdt
    }

    // -----------------------------------------------------------------------
    // Nodos
    // -----------------------------------------------------------------------

    pub(crate) fn semilla_inodo(&self, num: u32, generacion: u32) -> u32 {
        let c = crc32c(self.semilla, &num.to_le_bytes());
        crc32c(c, &generacion.to_le_bytes())
    }

    fn inodo_csum(&self, num: u32, b: &[u8]) -> u32 {
        let extra = if b.len() > TAM_INODO_BASE + 1 { l16(b, ino::EXTRA) as usize } else { 0 };
        let con_hi = extra >= 4 && b.len() >= ino::CSUM_HI + 2;
        // Los campos de la propia suma cuentan como ceros.
        let mut c = self.semilla_inodo(num, l32(b, ino::GENERACION));
        c = crc32c(c, &b[..ino::CSUM_LO]);
        c = crc32c(c, &[0, 0]);
        if !con_hi {
            return crc32c(c, &b[ino::CSUM_LO + 2..]) & 0xFFFF;
        }
        c = crc32c(c, &b[ino::CSUM_LO + 2..ino::CSUM_HI]);
        c = crc32c(c, &[0, 0]);
        crc32c(c, &b[ino::CSUM_HI + 2..])
    }

    pub(crate) fn ubicacion_de_inodo(&mut self, n: u32) -> R<(u64, usize)> {
        self.inodo_ubicacion(n)
    }

    fn inodo_ubicacion(&mut self, n: u32) -> R<(u64, usize)> {
        if n == 0 || n > self.g.inodos {
            return Err(ErrorArchivos::NodoInvalido);
        }
        let grupo = (n - 1) / self.g.ipg;
        let idx = (n - 1) % self.g.ipg;
        let gd = self.gd_leer(grupo)?;
        let desp = idx as u64 * self.g.tam_inodo as u64;
        let bloque = gd.tabla + desp / self.g.tb as u64;
        if gd.tabla == 0 || bloque >= self.g.bloques {
            return Err(self.dano("tabla de nodos fuera del volumen", gd.tabla, self.g.bloques, bloque));
        }
        Ok((bloque, (desp % self.g.tb as u64) as usize))
    }

    /// Lee los bytes de un nodo y comprueba su suma. No mira el mapa de bits.
    pub(crate) fn leer_inodo_crudo(&mut self, n: u32) -> R<Inodo> {
        let (b, off) = self.inodo_ubicacion(n)?;
        self.traer(b)?;
        let datos = self.ver(b)[off..off + self.g.tam_inodo].to_vec();
        if self.r.csum {
            let extra = if datos.len() > TAM_INODO_BASE + 1 { l16(&datos, ino::EXTRA) as usize } else { 0 };
            let con_hi = extra >= 4 && datos.len() >= ino::CSUM_HI + 2;
            let guardada = l16(&datos, ino::CSUM_LO) as u32
                | if con_hi { (l16(&datos, ino::CSUM_HI) as u32) << 16 } else { 0 };
            let calculada = self.inodo_csum(n, &datos);
            // Un nodo nunca escrito (todo ceros) no lleva suma.
            let vacio = datos.iter().all(|&x| x == 0);
            if guardada != calculada && !vacio {
                return Err(self.dano("suma del nodo", n as u64, calculada as u64, guardada as u64));
            }
        }
        if datos.len() > TAM_INODO_BASE + 1 && (l16(&datos, ino::EXTRA) as usize) > datos.len() - TAM_INODO_BASE {
            let e = l16(&datos, ino::EXTRA) as u64;
            return Err(self.dano("tamaño extra del nodo", n as u64, (datos.len() - TAM_INODO_BASE) as u64, e));
        }
        Ok(Inodo { num: n, b: datos })
    }

    /// Escribe un nodo (con su suma) en la transacción.
    pub(crate) fn escribir_inodo(&mut self, i: &Inodo) -> R<()> {
        let (b, off) = self.inodo_ubicacion(i.num)?;
        let mut bloque = self.meta(b)?;
        let tam = self.g.tam_inodo;
        let mut datos = i.b.clone();
        if self.r.csum {
            let extra = if datos.len() > TAM_INODO_BASE + 1 { l16(&datos, ino::EXTRA) as usize } else { 0 };
            let con_hi = extra >= 4 && datos.len() >= ino::CSUM_HI + 2;
            let c = self.inodo_csum(i.num, &datos);
            e16(&mut datos, ino::CSUM_LO, c as u16);
            if con_hi {
                e16(&mut datos, ino::CSUM_HI, (c >> 16) as u16);
            }
        }
        bloque[off..off + tam].copy_from_slice(&datos);
        self.poner_meta(b, bloque);
        self.por_confirmar.insert(i.num);
        Ok(())
    }

    /// Una «generación» para un nodo nuevo: distinta cada vez y sin depender de
    /// un reloj ni de azar del sistema.
    pub(crate) fn generacion_nueva(&mut self, num: u32) -> u32 {
        self.contador_generacion = self.contador_generacion.wrapping_add(0x9E37_79B1);
        let mut x = self.contador_generacion ^ num.rotate_left(13) ^ (self.hora.nanosegundos);
        x ^= (self.hora.segundos as u32).rotate_left(7);
        x = x.wrapping_mul(0x85EB_CA6B);
        x ^ (x >> 15)
    }

    pub(crate) fn tiempo_ahora(&self) -> Tiempo {
        self.hora
    }
}
