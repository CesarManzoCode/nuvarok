//! Lo que es de cada espacio: su PPGTT, sus lotes y, por motor, su contexto
//! (la imagen del estado que el motor guarda y vuelve a cargar).

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::pci::dma;
use controlador::{Causa, Fallo};

use super::anillo::Anillo;
use super::ordenes::{self, Clase};
use super::ppgtt::Ppgtt;
use super::{BASE_BCS, BASE_VCS, BASE_VECS, DEL_MODULO, Motores};
use crate::chip::{Chip, Plataforma};
use crate::memoria::{Bufers, PAGINA};
use crate::mmio::Mmio;

/// Palabras que caben en un lote de un cliente.
pub const PALABRAS_DE_LOTE: usize = 16 * 1024;
/// Las que caben en uno del módulo: un cuadro de video va entero en un lote,
/// cada rebanada trae sus listas y pesos y al codificar hay un objeto por
/// macrobloque.
pub const PALABRAS_DE_LOTE_PROPIO: usize = 128 * 1024;
/// Lotes que un espacio puede tener a la vez.
const LOTES: usize = 4;
/// Dónde quedan los lotes en el espacio de un cliente: debajo de lo suyo.
const LOTES_EN_CLIENTE: u64 = 0x10_0000;

/// La imagen de un contexto de dibujo de gen 6 y 7, en páginas: la mayor de
/// las que piden (Haswell usa 17).
const PAGINAS_GEN6: u64 = 22;
/// Las de gen 8 (la primera es su página de estado).
const PAGINAS_EXECLIST_DIBUJO: u64 = 22;
const PAGINAS_EXECLIST_OTROS: u64 = 3;
const BYTES_ANILLO_EXECLIST: u32 = 16 * 1024;

/// Registros de la imagen de un contexto de gen 8: posición de la palabra.
const CTX_CONTROL: usize = 0x03;
const CTX_CABEZA: usize = 0x05;
const CTX_COLA: usize = 0x07;
const CTX_COMIENZO: usize = 0x09;
const CTX_ANILLO_CONTROL: usize = 0x0b;
const CTX_PDP3_ALTO: usize = 0x25;
/// Las órdenes de la imagen de Broadwell: cuántas palabras se saltan antes,
/// cuántos registros carga y cuáles.
const DIBUJO: [(usize, bool, &[u32]); 3] = [
    (1, true, &[0x244, 0x034, 0x030, 0x038, 0x03c, 0x168, 0x140, 0x110, 0x11c, 0x114, 0x118, 0x1c0, 0x1c4, 0x1c8]),
    (3, true, &[0x3a8, 0x28c, 0x288, 0x284, 0x280, 0x27c, 0x278, 0x274, 0x270]),
    (13, false, &[0x0c8]),
];
const OTROS: [(usize, bool, &[u32]); 3] = [
    (1, false, &[0x244, 0x034, 0x030, 0x038, 0x03c, 0x168, 0x140, 0x110, 0x11c, 0x114, 0x118]),
    (9, false, &[0x3a8, 0x28c, 0x288, 0x284, 0x280, 0x27c, 0x278, 0x274, 0x270]),
    (13, false, &[0x200, 0x028]),
];
const LRI_EN_ORDEN: u32 = 1 << 12;

const ELSP: usize = 0x230;
const RING_INSTPM: usize = 0xc0;
const RING_PSMI: usize = 0x50;
const PP_DIR_DCLV: usize = 0x220;
const PP_DIR_BASE: usize = 0x228;

/// Los lotes de un espacio.
struct Lotes {
    bufer: u32,
    cpu: usize,
    /// Dónde los ve el motor: en la GGTT o en el espacio del cliente.
    direccion: u64,
    ocupados: [Option<u64>; LOTES],
    proximo: usize,
    /// Palabras que caben en cada uno.
    palabras: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Hueco {
    pub indice: usize,
    /// El trabajo que todavía puede estar usándolo.
    pub ocupado: Option<u64>,
}

impl Lotes {
    fn nuevos(regs: &Mmio, bufers: &mut Bufers, palabras: usize) -> Result<(Lotes, u64), Fallo> {
        let (bufer, ggtt) = bufers.interno(regs, palabras as u64 * 4 * LOTES as u64)?;
        let cpu = bufers.dar_mut(bufer)?.cpu()?;
        Ok((Lotes { bufer, cpu, direccion: ggtt, ocupados: [None; LOTES], proximo: 0, palabras }, ggtt))
    }

    fn siguiente(&self) -> Hueco {
        let indice = self.proximo % LOTES;
        Hueco { indice, ocupado: self.ocupados.get(indice).copied().flatten() }
    }

    /// Copia un lote a su hueco y da dónde lo ve el motor.
    fn copiar(&mut self, indice: usize, palabras: &[u32]) -> Result<u64, Fallo> {
        if palabras.len() > self.palabras || indice >= LOTES {
            return Err(Fallo::nuevo(Causa::Argumento, format!("un lote lleva como mucho {} palabras", self.palabras)));
        }
        let desde = indice as u64 * self.palabras as u64 * 4;
        for (n, &p) in palabras.iter().enumerate() {
            // SEGURIDAD: `indice` y el largo se comprobaron: cae dentro del
            // búfer de lotes, que es del módulo.
            unsafe { core::ptr::write_volatile((self.cpu + desde as usize + n * 4) as *mut u32, p) };
        }
        dma::barrera();
        Ok(self.direccion + desde)
    }

    fn ocupar(&mut self, indice: usize, trabajo: u64) {
        if let Some(o) = self.ocupados.get_mut(indice) {
            *o = Some(trabajo);
        }
        self.proximo = (indice + 1) % LOTES;
    }
}

/// El contexto de un espacio en un motor.
struct DeMotor {
    bufer: u32,
    direccion: u64,
    cpu: usize,
    /// En gen 8 cada contexto lleva su anillo.
    anillo: Option<Anillo>,
    /// Todavía no se ha cargado nunca: no hay estado que restaurar.
    nuevo: bool,
    /// Su motor se reinició: la imagen hay que armarla otra vez.
    rehacer: bool,
}

impl DeMotor {
    fn escribir(&self, palabra: usize, valor: u32) {
        // La imagen de registros está en la segunda página.
        // SEGURIDAD: `palabra` es menor que 1024: cae en esa página del búfer
        // propio de la imagen.
        unsafe { core::ptr::write_volatile((self.cpu + PAGINA as usize + (palabra % 1024) * 4) as *mut u32, valor) };
    }

    fn soltar(self, regs: &Mmio, bufers: &mut Bufers) {
        let _ = bufers.destruir(regs, self.bufer);
        if let Some(a) = self.anillo {
            let _ = bufers.destruir(regs, a.bufer);
        }
    }
}

pub(super) struct Contexto {
    pub espacio: Option<Ppgtt>,
    lotes: Lotes,
    motores: BTreeMap<u8, DeMotor>,
    /// El número que distingue su contexto en gen 8.
    numero: u32,
}

fn clave(c: Clase) -> u8 {
    match c {
        Clase::Dibujo => 0,
        Clase::Copias => 1,
        Clase::Video => 2,
    }
}

impl Contexto {
    pub fn del_modulo(chip: &Chip, regs: &Mmio, bufers: &mut Bufers) -> Result<Contexto, Fallo> {
        let espacio = if chip.generacion() >= 6 { Some(Ppgtt::nuevo(chip, regs, bufers)?) } else { None };
        let (lotes, _) = Lotes::nuevos(regs, bufers, PALABRAS_DE_LOTE_PROPIO)?;
        Ok(Contexto { espacio, lotes, motores: BTreeMap::new(), numero: 1 })
    }

    pub fn de_cliente(chip: &Chip, regs: &Mmio, bufers: &mut Bufers, id: u32) -> Result<Contexto, Fallo> {
        let mut espacio = Ppgtt::nuevo(chip, regs, bufers)?;
        let (mut lotes, _) = Lotes::nuevos(regs, bufers, PALABRAS_DE_LOTE)?;
        let paginas = bufers.dar(lotes.bufer)?.paginas.clone();
        if let Err(f) = espacio.mapear(regs, bufers, LOTES_EN_CLIENTE, &paginas, false) {
            espacio.soltar(regs, bufers);
            let _ = bufers.destruir(regs, lotes.bufer);
            return Err(f);
        }
        lotes.direccion = LOTES_EN_CLIENTE;
        Ok(Contexto { espacio: Some(espacio), lotes, motores: BTreeMap::new(), numero: id.wrapping_add(1) })
    }

    /// Un trabajo suyo terminó en el motor de `clase`, con el anillo en `cola`.
    pub fn hecho(&mut self, clase: Clase, cola: u32) {
        if let Some(m) = self.motores.get_mut(&clave(clase)) {
            if let Some(a) = m.anillo.as_mut() {
                a.leido = cola;
                // Ya se guardó una vez: que la próxima carga lo restaure.
                m.escribir(CTX_CONTROL, control_de_contexto(false));
            }
        }
    }

    pub fn soltar(mut self, regs: &Mmio, bufers: &mut Bufers) {
        if let Some(mut e) = self.espacio.take() {
            e.soltar(regs, bufers);
        }
        let _ = bufers.destruir(regs, self.lotes.bufer);
        for (_, m) in core::mem::take(&mut self.motores) {
            m.soltar(regs, bufers);
        }
    }

    /// Tras un sueño o un reinicio las imágenes se vuelven a armar.
    pub fn reanudar(&mut self, regs: &Mmio, bufers: &Bufers) {
        if let Some(e) = &self.espacio {
            e.reanudar(regs, bufers);
        }
        for clase in [Clase::Dibujo, Clase::Copias, Clase::Video] {
            self.tras_reinicio(clase);
        }
        self.lotes.ocupados = [None; LOTES];
    }

    /// Tras reiniciar el motor de `clase`, su imagen se rearma antes de usarla.
    pub fn tras_reinicio(&mut self, clase: Clase) {
        if let Some(m) = self.motores.get_mut(&clave(clase)) {
            m.rehacer = true;
            m.nuevo = true;
            if let Some(a) = m.anillo.as_mut() {
                a.vaciar();
            }
        }
    }
}

fn control_de_contexto(sin_restaurar: bool) -> u32 {
    // Registro con máscara: sin cambio de contexto por semáforos, guardar al
    // salir, sin el almacén de recursos y restaurar (salvo la primera vez).
    let base = (1u32 << 3) << 16 | 1 << 3 | (1 << 0 | 1 << 1 | 1 << 2) << 16;
    base | u32::from(sin_restaurar)
}

/// Arma la imagen de registros de un contexto nuevo de gen 8.
fn imagen(m: &DeMotor, base: usize, dibujo: bool, raices: [u64; 4], cuatro: bool) {
    let grupos = if dibujo { &DIBUJO } else { &OTROS };
    let mut i = 0;
    for &(salto, en_orden, registros) in grupos {
        i += salto;
        let marca = if en_orden { LRI_EN_ORDEN } else { 0 };
        m.escribir(i, ordenes::CARGAR_REGISTRO | (registros.len() as u32 * 2 - 1) | marca);
        i += 1;
        for &r in registros {
            m.escribir(i, (base + r as usize) as u32);
            m.escribir(i + 1, 0);
            i += 2;
        }
    }
    m.escribir(CTX_CONTROL, control_de_contexto(true));
    if let Some(a) = &m.anillo {
        m.escribir(CTX_CABEZA, 0);
        m.escribir(CTX_COLA, 0);
        m.escribir(CTX_COMIENZO, a.direccion as u32);
        m.escribir(CTX_ANILLO_CONTROL, (a.bytes - PAGINA as u32) | 1);
    }
    // PDP3, PDP2, PDP1 y PDP0: alta y baja de cada una. Con cuatro niveles la
    // raíz va en PDP0.
    for n in 0..4 {
        let valor = if cuatro { if n == 0 { raices[0] } else { 0 } } else { raices.get(n).copied().unwrap_or(0) };
        let alto = CTX_PDP3_ALTO + (3 - n) * 4;
        m.escribir(alto, (valor >> 32) as u32);
        m.escribir(alto + 2, valor as u32);
    }
    dma::barrera();
}

impl Motores {
    fn contexto(&mut self, id: u32) -> Result<&mut Contexto, Fallo> {
        self.contextos.get_mut(&id).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay cliente {}", id)))
    }

    pub(super) fn hueco(&mut self, id: u32) -> Result<Hueco, Fallo> {
        Ok(self.contexto(id)?.lotes.siguiente())
    }

    pub(super) fn copiar_lote(&mut self, id: u32, indice: usize, palabras: &[u32]) -> Result<u64, Fallo> {
        self.contexto(id)?.lotes.copiar(indice, palabras)
    }

    pub(super) fn ocupar_hueco(&mut self, id: u32, indice: usize, trabajo: u64) -> Result<(), Fallo> {
        self.contexto(id)?.lotes.ocupar(indice, trabajo);
        Ok(())
    }

    /// Carga el directorio del espacio en el motor (gen 6 y 7).
    pub(super) fn cargar_espacio(&mut self, r: &mut Vec<u32>, id: u32, base: usize, borrador: u64) -> Result<(), Fallo> {
        let Some(e) = &self.contexto(id)?.espacio else { return Ok(()) };
        let uno = ordenes::CARGAR_REGISTRO | 1;
        r.extend_from_slice(&[uno, (base + PP_DIR_DCLV) as u32, 0xffff_ffff]);
        r.extend_from_slice(&[uno, (base + PP_DIR_BASE) as u32, e.base_directorio()]);
        ordenes::guardar_registro(r, base + PP_DIR_BASE, borrador);
        // Invalidar la TLB (registro con máscara).
        r.extend_from_slice(&[uno, (base + RING_INSTPM) as u32, 1 << 25 | 1 << 9]);
        Ok(())
    }

    /// El contexto de dibujo de gen 6 y 7: `MI_SET_CONTEXT`.
    pub(super) fn cambiar_contexto(
        &mut self,
        regs: &Mmio,
        bufers: &mut Bufers,
        r: &mut Vec<u32>,
        i: usize,
        id: u32,
    ) -> Result<(), Fallo> {
        if self.motores.get(i).is_some_and(|m| m.cargado == Some(id)) {
            return Ok(());
        }
        let generacion = self.chip.generacion();
        let haswell = self.chip.plataforma == Plataforma::Haswell;
        let borrador = self.motores.get(i).map_or(0, |m| m.estado) + super::BORRADOR as u64;
        let c = self.contexto(id)?;
        if !c.motores.contains_key(&0) {
            let (bufer, direccion) = bufers.interno(regs, PAGINAS_GEN6 * PAGINA)?;
            let cpu = bufers.dar_mut(bufer)?.cpu()?;
            c.motores.insert(0, DeMotor { bufer, direccion, cpu, anillo: None, nuevo: true, rehacer: false });
        }
        let m = c.motores.get_mut(&0).ok_or_else(|| Fallo::protocolo(String::from("el contexto se perdió")))?;
        let mut banderas = ordenes::EN_GGTT_CONTEXTO | ordenes::GUARDAR_EXTENDIDO | ordenes::CARGAR_EXTENDIDO;
        if core::mem::replace(&mut m.nuevo, false) {
            banderas |= ordenes::NO_CARGAR;
        }
        let imagen = m.direccion as u32;
        // Haswell: que los demás motores no se duerman durante el cambio.
        let otros = [BASE_BCS, BASE_VCS, BASE_VECS];
        let dormir = |r: &mut Vec<u32>, dejar: bool| {
            r.push(ordenes::CARGAR_REGISTRO | (otros.len() as u32 * 2 - 1));
            for base in otros {
                r.push((base + RING_PSMI) as u32);
                r.push(1 << 16 | u32::from(!dejar));
            }
        };
        if generacion == 7 {
            r.push(ordenes::ARBITRAJE);
            if haswell {
                dormir(r, false);
            }
        }
        r.extend_from_slice(&[ordenes::NADA, ordenes::PONER_CONTEXTO, imagen | banderas, ordenes::NADA]);
        if generacion == 7 {
            if haswell {
                dormir(r, true);
                ordenes::guardar_registro(r, BASE_VECS + RING_PSMI, borrador);
            }
            r.push(ordenes::ARBITRAJE | 1);
        }
        Ok(())
    }

    /// El anillo del contexto `id` en el motor `i` (gen 8).
    pub(super) fn anillo_de_contexto(&mut self, i: usize, id: u32) -> Result<&mut Anillo, Fallo> {
        let clase = self.motores.get(i).map_or(Clase::Dibujo, |m| m.clase);
        self.contexto(id)?
            .motores
            .get_mut(&clave(clase))
            .and_then(|m| m.anillo.as_mut())
            .ok_or_else(|| Fallo::protocolo(String::from("el contexto no tiene anillo")))
    }

    fn crear_de_motor(&mut self, regs: &Mmio, bufers: &mut Bufers, i: usize, id: u32) -> Result<(), Fallo> {
        let Some((clase, base)) = self.motores.get(i).map(|m| (m.clase, m.base)) else {
            return Err(Fallo::protocolo(format!("no hay motor {}", i)));
        };
        let c = self.contexto(id)?;
        let Some(espacio) = &c.espacio else { return Err(Fallo::protocolo(String::from("el contexto no tiene espacio"))) };
        let (raices, cuatro) = (espacio.raices(), espacio.cuatro_niveles());
        let dibujo = clase == Clase::Dibujo;
        if let Some(m) = c.motores.get_mut(&clave(clase)) {
            if core::mem::replace(&mut m.rehacer, false) {
                imagen(m, base, dibujo, raices, cuatro);
            }
            return Ok(());
        }
        let paginas = if dibujo { PAGINAS_EXECLIST_DIBUJO } else { PAGINAS_EXECLIST_OTROS };
        let (bufer, direccion) = bufers.interno(regs, paginas * PAGINA)?;
        let cpu = bufers.dar_mut(bufer)?.cpu()?;
        let anillo = Anillo::nuevo(regs, bufers, BYTES_ANILLO_EXECLIST)?;
        let m = DeMotor { bufer, direccion, cpu, anillo: Some(anillo), nuevo: true, rehacer: false };
        imagen(&m, base, dibujo, raices, cuatro);
        c.motores.insert(clave(clase), m);
        Ok(())
    }

    /// Escribe en el anillo del contexto y se lo entrega al motor por `ELSP`.
    pub(super) fn enviar_execlist(
        &mut self,
        regs: &Mmio,
        bufers: &mut Bufers,
        i: usize,
        id: u32,
        r: &[u32],
    ) -> Result<u32, Fallo> {
        self.crear_de_motor(regs, bufers, i, id)?;
        self.esperar_sitio(regs, i, id, r.len())?;
        let Some((clase, base)) = self.motores.get(i).map(|m| (m.clase, m.base)) else {
            return Err(Fallo::protocolo(format!("no hay motor {}", i)));
        };
        let c = self.contexto(id)?;
        let numero = c.numero;
        let cuatro = c.espacio.as_ref().is_some_and(Ppgtt::cuatro_niveles);
        let m = c.motores.get_mut(&clave(clase)).ok_or_else(|| Fallo::protocolo(String::from("el contexto se perdió")))?;
        let a = m.anillo.as_mut().ok_or_else(|| Fallo::protocolo(String::from("el contexto no tiene anillo")))?;
        a.escribir(r);
        let cola = a.cola;
        m.escribir(CTX_COLA, cola);
        dma::barrera();
        // Válido, con privilegios (para las órdenes del anillo), coherente con
        // la caché compartida y el modo de direcciones.
        let modo = if cuatro { 3u64 } else { 1 };
        let descriptor = m.direccion | 1 | 1 << 5 | 1 << 8 | modo << 3 | u64::from(numero) << 32;
        // Dos puestos: el segundo vacío; la última palabra lanza el envío.
        for v in [0, 0, (descriptor >> 32) as u32, descriptor as u32] {
            self.energia.escribir(regs, base + ELSP, v);
        }
        Ok(cola)
    }
}

/// El contexto del módulo no se cierra nunca.
const _: () = assert!(DEL_MODULO == 0);
