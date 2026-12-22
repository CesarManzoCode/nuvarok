//! PCI y aparatos virtio sin procesador virtual: un conductor de prueba hace de
//! invitado sobre una memoria de prueba. Encuentra cada aparato por la
//! configuración PCI, lo prepara como lo haría un sistema (capacidades, MSI-X,
//! características, colas), le manda peticiones y comprueba lo que vuelve; y
//! después le hace lo que un invitado hostil haría. Al final, dos invitados
//! propios en código de máquina, sobre una máquina virtual completa, usan
//! virtio-blk y virtio-net por PCI con interrupciones MSI-X. No toca ningún
//! disco.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use biblioteca as nv;
use comun::bloques::{AparatoBloques, ErrorBloques, comprobar_pedido};
use nv::sinc::Mutex;

use maquinas::interfaz::{AparatoVirtual, Bus, EspacioBus, FueraDeMemoria, Linea, MemoriaInvitado, Mensajes};
use maquinas::pci::{ConfigPuente, Puente};
use maquinas::virtio::bloque::{self, Bloque};
use maquinas::virtio::consola::Consola;
use maquinas::virtio::enlace::{Conmutador, Receptor};
use maquinas::virtio::entrada::{self, Clase, Entrada};
use maquinas::virtio::entropia::Entropia;
use maquinas::virtio::globo::{self, AvisoMemoria, Globo};
use maquinas::virtio::red::Red;
use maquinas::virtio::video::{self, Video};
use maquinas::virtio::vsock::{self, Cabecera, EstadoConexion, Vsock};
use maquinas::virtio::enlace::Enlace;
use maquinas::virtio::{Modelo, Transporte};
use nv::Recurso;

use crate::ctx::Ctx;
use crate::informe::{Falla, Informe, R, dice, exigir};
use crate::pruebas::maquinas::{armar, correr_hasta_el_fin, palabra, probar, pvh};

const LARGO_MEMORIA: usize = 4 << 20;
const ECAM: u64 = 0xE000_0000;
const VENTANA: u64 = 0xC000_0000;

const VERSION_1: u64 = 1 << 32;
const INDIRECTOS: u64 = 1 << 28;
const INDICE_EVENTO: u64 = 1 << 29;
const EMPAQUETADA: u64 = 1 << 34;
const REINICIO_DE_COLA: u64 = 1 << 40;

const LISTO: u8 = 1 | 2 | 4 | 8;
const NECESITA_REINICIO: u8 = 0x40;

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx) {
    informe.probar_con("PCI virtual: puertos, ECAM, BAR que se mueven y ventana de acceso", pci);
    informe.probar_con("virtio-blk con colas divididas", |d| bloque_completo(d, 0));
    informe.probar_con("virtio-blk con colas empaquetadas", |d| bloque_completo(d, EMPAQUETADA));
    informe.probar_con("MSI-X enmascarado, índice de evento, INTx y reinicio de una cola", interrupciones);
    informe.probar_con("virtio-net entre dos máquinas por el conmutador", red);
    informe.probar_con("virtio-console y virtio-rng", consola_y_azar);
    informe.probar_con("virtio-balloon: inflar, estadísticas y páginas libres", globo_completo);
    informe.probar_con("virtio-input: teclado y tableta", entradas);
    informe.probar_con("virtio-gpu 2D: recurso, salida y superficie", graficos);
    informe.probar_con("virtio-vsock: conexiones en los dos sentidos", sockets);
    informe.probar_con("virtio contra un invitado hostil", hostil);
    informe.probar("Invitado real: encuentra virtio-blk por PCI, escribe y lee con MSI-X", || probar(ctx, invitado_bloque));
    informe.probar("Invitado real: virtio-net envía y recibe con MSI-X", || probar(ctx, invitado_red));
}

// ------------------------------------------------------------------ la máquina

struct Memoria(Mutex<Vec<u8>>);

impl Memoria {
    fn rango(largo_total: usize, direccion: u64, largo: usize) -> Result<usize, FueraDeMemoria> {
        let fuera = FueraDeMemoria { direccion, largo: largo as u64 };
        let desde = usize::try_from(direccion).map_err(|_| fuera)?;
        match desde.checked_add(largo) {
            Some(f) if f <= largo_total => Ok(desde),
            _ => Err(fuera),
        }
    }
}

impl MemoriaInvitado for Memoria {
    fn leer(&self, direccion: u64, destino: &mut [u8]) -> Result<(), FueraDeMemoria> {
        let m = self.0.tomar();
        let p = Self::rango(m.len(), direccion, destino.len())?;
        destino.copy_from_slice(&m[p..p + destino.len()]);
        Ok(())
    }

    fn escribir(&self, direccion: u64, origen: &[u8]) -> Result<(), FueraDeMemoria> {
        let mut m = self.0.tomar();
        let p = Self::rango(m.len(), direccion, origen.len())?;
        m[p..p + origen.len()].copy_from_slice(origen);
        Ok(())
    }

    fn leer_u16_adquirir(&self, direccion: u64) -> Result<u16, FueraDeMemoria> {
        let mut b = [0u8; 2];
        self.leer(direccion, &mut b)?;
        Ok(u16::from_le_bytes(b))
    }

    fn escribir_u16_liberar(&self, direccion: u64, valor: u16) -> Result<(), FueraDeMemoria> {
        self.escribir(direccion, &valor.to_le_bytes())
    }

    fn barrera(&self) {
        core::sync::atomic::fence(Ordering::SeqCst);
    }
}

type Rango = (EspacioBus, u64, u64, Arc<dyn AparatoVirtual>);

#[derive(Default)]
struct BusPrueba(Mutex<Vec<Rango>>);

impl Bus for BusPrueba {
    fn agregar(&self, espacio: EspacioBus, base: u64, largo: u64, aparato: Arc<dyn AparatoVirtual>) -> bool {
        let mut r = self.0.tomar();
        if r.iter().any(|x| x.0 == espacio && base < x.1 + x.2 && x.1 < base + largo) {
            return false;
        }
        r.push((espacio, base, largo, aparato));
        true
    }

    fn quitar(&self, espacio: EspacioBus, base: u64) -> bool {
        let mut r = self.0.tomar();
        let antes = r.len();
        r.retain(|x| !(x.0 == espacio && x.1 == base));
        antes != r.len()
    }
}

impl BusPrueba {
    fn buscar(&self, espacio: EspacioBus, direccion: u64) -> Option<(u64, Arc<dyn AparatoVirtual>)> {
        self.0
            .tomar()
            .iter()
            .find(|x| x.0 == espacio && direccion >= x.1 && direccion < x.1 + x.2)
            .map(|x| (direccion - x.1, x.3.clone()))
    }

    fn leer(&self, espacio: EspacioBus, direccion: u64, datos: &mut [u8]) {
        datos.fill(0xFF);
        if let Some((d, a)) = self.buscar(espacio, direccion) {
            a.leer(d, datos);
        }
    }

    fn escribir(&self, espacio: EspacioBus, direccion: u64, datos: &[u8]) {
        if let Some((d, a)) = self.buscar(espacio, direccion) {
            a.escribir(d, datos);
        }
    }
}

#[derive(Default)]
struct Buzon(Mutex<Vec<(u64, u32)>>);

impl Mensajes for Buzon {
    fn enviar(&self, direccion: u64, dato: u32) {
        self.0.tomar().push((direccion, dato));
    }
}

#[derive(Default)]
struct LineaPrueba(AtomicU32);

impl Linea for LineaPrueba {
    fn nivel(&self, alto: bool) {
        self.0.store(u32::from(alto), Ordering::SeqCst);
    }
}

struct Maquina {
    bus: Arc<BusPrueba>,
    buzon: Arc<Buzon>,
    linea: Arc<LineaPrueba>,
    memoria: Arc<Memoria>,
    puente: Arc<Puente>,
    libre: AtomicU64,
}

impl Maquina {
    fn nueva() -> Result<Maquina, Falla> {
        let bus = Arc::new(BusPrueba::default());
        let buzon = Arc::new(Buzon::default());
        let linea = Arc::new(LineaPrueba::default());
        let lineas = [(); 4].map(|_| (linea.clone() as Arc<dyn Linea>, 11u8));
        let config = ConfigPuente { ecam: Some(ECAM), ventana: (VENTANA, 16 << 20), lineas };
        let puente = Puente::nuevo(bus.clone(), buzon.clone(), config)
            .map_err(|e| Falla::texto(format!("Puente::nuevo: {:?}", e)))?;
        let memoria = Arc::new(Memoria(Mutex::new(vec![0; LARGO_MEMORIA])));
        Ok(Maquina { bus, buzon, linea, memoria, puente, libre: AtomicU64::new(0x1000) })
    }

    fn reservar(&self, largo: usize) -> Result<u64, Falla> {
        let paso = (largo as u64 + 0xFFF) & !0xFFF;
        let base = self.libre.fetch_add(paso, Ordering::Relaxed);
        exigir(base + paso <= LARGO_MEMORIA as u64, || "se acabó la memoria de prueba".into())?;
        Ok(base)
    }

    fn poner(&self, datos: &[u8]) -> Result<u64, Falla> {
        let d = self.reservar(datos.len())?;
        self.escribir(d, datos)?;
        Ok(d)
    }

    fn escribir(&self, d: u64, datos: &[u8]) -> Result<(), Falla> {
        self.memoria.escribir(d, datos).map_err(|e| Falla::texto(format!("memoria de prueba: {:?}", e)))
    }

    fn leer(&self, d: u64, largo: usize) -> Result<Vec<u8>, Falla> {
        let mut v = vec![0; largo];
        self.memoria.leer(d, &mut v).map_err(|e| Falla::texto(format!("memoria de prueba: {:?}", e)))?;
        Ok(v)
    }

    fn u16(&self, d: u64) -> Result<u16, Falla> {
        let v = self.leer(d, 2)?;
        Ok(u16::from_le_bytes([v[0], v[1]]))
    }

    fn u32(&self, d: u64) -> Result<u32, Falla> {
        let v = self.leer(d, 4)?;
        Ok(u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
    }

    fn apuntar(&self, devfn: u8, registro: usize) {
        let v = 0x8000_0000u32 | u32::from(devfn) << 8 | (registro as u32 & 0xFC);
        self.bus.escribir(EspacioBus::Puertos, 0xCF8, &v.to_le_bytes());
    }

    fn cfg(&self, devfn: u8, registro: usize, largo: usize) -> u32 {
        self.apuntar(devfn, registro);
        let mut b = [0u8; 4];
        self.bus.leer(EspacioBus::Puertos, 0xCFC + (registro as u64 & 3), &mut b[..largo]);
        u32::from_le_bytes(b)
    }

    fn poner_cfg(&self, devfn: u8, registro: usize, largo: usize, valor: u32) {
        self.apuntar(devfn, registro);
        self.bus.escribir(EspacioBus::Puertos, 0xCFC + (registro as u64 & 3), &valor.to_le_bytes()[..largo]);
    }

    fn mmio(&self, direccion: u64, largo: usize) -> u64 {
        let mut b = [0u8; 8];
        self.bus.leer(EspacioBus::Mmio, direccion, &mut b[..largo]);
        u64::from_le_bytes(b)
    }

    fn poner_mmio(&self, direccion: u64, largo: usize, valor: u64) {
        self.bus.escribir(EspacioBus::Mmio, direccion, &valor.to_le_bytes()[..largo]);
    }

    /// Los vectores (dato del mensaje menos 0x40) que llegaron, y los olvida.
    fn vectores(&self) -> Vec<u32> {
        core::mem::take(&mut *self.buzon.0.tomar()).into_iter().map(|(_, d)| d - 0x40).collect()
    }

    fn conectar<M: Modelo>(&self, modelo: M) -> Result<(Arc<Transporte<M>>, Arc<Mutex<Vec<String>>>), Falla> {
        // Las causas de fallo se juntan en vez de ir a la pantalla.
        let causas: Arc<Mutex<Vec<String>>> = Arc::default();
        let destino = causas.clone();
        let t = Transporte::nuevo(modelo, self.memoria.clone(), Arc::new(move |c: &str| destino.tomar().push(String::from(c))));
        t.conectar(&self.puente).map_err(|e| Falla::texto(format!("conectar al bus PCI: {:?}", e)))?;
        Ok((t, causas))
    }
}

// ---------------------------------------------------------------- el conductor

#[derive(Default)]
struct ColaPrueba {
    indice: u16,
    tamano: u16,
    descriptores: u64,
    conductor: u64,
    aparato: u64,
    empaquetada: bool,
    // Dividida.
    libres: Vec<u16>,
    disponible: u16,
    visto: u16,
    cadenas: BTreeMap<u16, Vec<u16>>,
    // Empaquetada.
    puesto: u16,
    vuelta: bool,
    usado: u16,
    vuelta_usado: bool,
    siguiente_id: u16,
    ranuras: BTreeMap<u16, u16>,
}

/// Un tramo de una petición: dirección, largo y si lo escribe el aparato.
type Pieza = (u64, u32, bool);

fn descriptor(direccion: u64, largo: u32, a: u16, b: u16) -> [u8; 16] {
    let mut d = [0u8; 16];
    d[0..8].copy_from_slice(&direccion.to_le_bytes());
    d[8..12].copy_from_slice(&largo.to_le_bytes());
    d[12..14].copy_from_slice(&a.to_le_bytes());
    d[14..16].copy_from_slice(&b.to_le_bytes());
    d
}

impl ColaPrueba {
    fn agregar(&mut self, m: &Maquina, piezas: &[Pieza], indirecta: bool) -> Result<u16, Falla> {
        if self.empaquetada {
            return self.agregar_empaquetada(m, piezas, indirecta);
        }
        let n = if indirecta { 1 } else { piezas.len() };
        exigir(self.libres.len() >= n, || "la cola de prueba se llenó".into())?;
        let mias: Vec<u16> = self.libres.split_off(self.libres.len() - n);
        if indirecta {
            let tabla = m.reservar(16 * piezas.len())?;
            for (k, &(d, l, escribe)) in piezas.iter().enumerate() {
                let banderas = u16::from(k + 1 < piezas.len()) | u16::from(escribe) << 1;
                m.escribir(tabla + 16 * k as u64, &descriptor(d, l, banderas, k as u16 + 1))?;
            }
            m.escribir(self.descriptores + 16 * u64::from(mias[0]), &descriptor(tabla, 16 * piezas.len() as u32, 4, 0))?;
        } else {
            for (k, &(d, l, escribe)) in piezas.iter().enumerate() {
                let sigue = k + 1 < piezas.len();
                let banderas = u16::from(sigue) | u16::from(escribe) << 1;
                let siguiente = if sigue { mias[k + 1] } else { 0 };
                m.escribir(self.descriptores + 16 * u64::from(mias[k]), &descriptor(d, l, banderas, siguiente))?;
            }
        }
        let cabeza = mias[0];
        m.escribir(self.conductor + 4 + 2 * u64::from(self.disponible % self.tamano), &cabeza.to_le_bytes())?;
        self.disponible = self.disponible.wrapping_add(1);
        m.escribir(self.conductor + 2, &self.disponible.to_le_bytes())?;
        self.cadenas.insert(cabeza, mias);
        Ok(cabeza)
    }

    fn agregar_empaquetada(&mut self, m: &Maquina, piezas: &[Pieza], indirecta: bool) -> Result<u16, Falla> {
        let id = self.siguiente_id;
        self.siguiente_id = (self.siguiente_id + 1) % self.tamano;
        let mut entradas: Vec<(u64, u32, u16)> = Vec::new();
        if indirecta {
            let tabla = m.reservar(16 * piezas.len())?;
            for (k, &(d, l, escribe)) in piezas.iter().enumerate() {
                m.escribir(tabla + 16 * k as u64, &descriptor(d, l, 0, u16::from(escribe) << 1))?;
            }
            entradas.push((tabla, 16 * piezas.len() as u32, 4));
        } else {
            for (k, &(d, l, escribe)) in piezas.iter().enumerate() {
                entradas.push((d, l, u16::from(k + 1 < piezas.len()) | u16::from(escribe) << 1));
            }
        }
        let cuantas = entradas.len() as u16;
        let mut primero = None;
        for (d, l, banderas) in entradas {
            let banderas = banderas | if self.vuelta { 1 << 7 } else { 1 << 15 };
            let lugar = self.descriptores + 16 * u64::from(self.puesto);
            // Las banderas del primero se escriben al final: publican la cadena.
            if primero.is_none() {
                m.escribir(lugar, &descriptor(d, l, id, 0))?;
                primero = Some((lugar, banderas));
            } else {
                m.escribir(lugar, &descriptor(d, l, id, banderas))?;
            }
            self.puesto += 1;
            if self.puesto == self.tamano {
                self.puesto = 0;
                self.vuelta = !self.vuelta;
            }
        }
        if let Some((lugar, banderas)) = primero {
            m.escribir(lugar + 14, &banderas.to_le_bytes())?;
        }
        self.ranuras.insert(id, cuantas);
        Ok(id)
    }

    /// Lo que el aparato devolvió desde la última vez: (id, bytes escritos).
    fn usados(&mut self, m: &Maquina) -> Result<Vec<(u16, u32)>, Falla> {
        let mut v = Vec::new();
        if self.empaquetada {
            loop {
                let lugar = self.descriptores + 16 * u64::from(self.usado);
                let banderas = m.u16(lugar + 14)?;
                if (banderas & 1 << 7 != 0) != self.vuelta_usado || (banderas & 1 << 15 != 0) != self.vuelta_usado {
                    return Ok(v);
                }
                let (largo, id) = (m.u32(lugar + 8)?, m.u16(lugar + 12)?);
                let n = self.ranuras.remove(&id).ok_or_else(|| Falla::texto(format!("volvió un id {} que no se puso", id)))?;
                self.usado += n;
                if self.usado >= self.tamano {
                    self.usado -= self.tamano;
                    self.vuelta_usado = !self.vuelta_usado;
                }
                v.push((id, largo));
            }
        }
        let indice = m.u16(self.aparato + 2)?;
        while self.visto != indice {
            let lugar = self.aparato + 4 + 8 * u64::from(self.visto % self.tamano);
            let (id, largo) = (m.u32(lugar)? as u16, m.u32(lugar + 4)?);
            let mias = self.cadenas.remove(&id).ok_or_else(|| Falla::texto(format!("volvió un id {} que no se puso", id)))?;
            self.libres.extend(mias);
            self.visto = self.visto.wrapping_add(1);
            v.push((id, largo));
        }
        // `used_event`: avisar con lo próximo (solo cuenta con índice de evento).
        m.escribir(self.conductor + 4 + 2 * u64::from(self.tamano), &self.visto.to_le_bytes())?;
        Ok(v)
    }
}

struct Conductor<'a> {
    m: &'a Maquina,
    devfn: u8,
    comun: u64,
    isr: u64,
    propio: u64,
    avisos: u64,
    paso_aviso: u64,
    /// Desplazamiento de la capacidad de la ventana de acceso.
    ventana: usize,
    msix: usize,
    tabla_msix: u64,
    caracteristicas: u64,
}

impl<'a> Conductor<'a> {
    /// Busca el aparato virtio de ese tipo en el bus y lee sus capacidades.
    fn buscar(m: &'a Maquina, tipo: u16) -> Result<Conductor<'a>, Falla> {
        let quiero = 0x1AF4 | u32::from(0x1040 + tipo) << 16;
        let devfn = (0..32u8)
            .map(|d| d << 3)
            .find(|&d| m.cfg(d, 0, 4) == quiero)
            .ok_or_else(|| Falla::texto(format!("no apareció el aparato virtio {} en el bus PCI", tipo)))?;
        let mut c = Conductor {
            m,
            devfn,
            comun: 0,
            isr: 0,
            propio: 0,
            avisos: 0,
            paso_aviso: 0,
            ventana: 0,
            msix: 0,
            tabla_msix: 0,
            caracteristicas: 0,
        };
        let bar = |n: u32| u64::from(m.cfg(devfn, 0x10 + 4 * n as usize, 4) & !0xF);
        let mut p = m.cfg(devfn, 0x34, 1) as usize;
        for _ in 0..48 {
            if p == 0 {
                break;
            }
            match m.cfg(devfn, p, 1) as u8 {
                0x09 => {
                    let (tipo, n) = (m.cfg(devfn, p + 3, 1), m.cfg(devfn, p + 4, 1));
                    let lugar = bar(n) + u64::from(m.cfg(devfn, p + 8, 4));
                    match tipo {
                        1 => c.comun = lugar,
                        2 => {
                            c.avisos = lugar;
                            c.paso_aviso = u64::from(m.cfg(devfn, p + 16, 4));
                        }
                        3 => c.isr = lugar,
                        4 => c.propio = lugar,
                        5 => c.ventana = p,
                        _ => {}
                    }
                }
                0x11 => {
                    c.msix = p;
                    let t = m.cfg(devfn, p + 4, 4);
                    c.tabla_msix = bar(t & 7) + u64::from(t & !7);
                }
                _ => {}
            }
            p = m.cfg(devfn, p + 1, 1) as usize;
        }
        exigir(c.comun != 0 && c.isr != 0 && c.avisos != 0 && c.ventana != 0 && c.msix != 0, || {
            "faltan capacidades virtio o MSI-X".into()
        })?;
        Ok(c)
    }

    fn comun(&self, desde: u64, largo: usize) -> u64 {
        self.m.mmio(self.comun + desde, largo)
    }

    fn poner_comun(&self, desde: u64, largo: usize, valor: u64) {
        self.m.poner_mmio(self.comun + desde, largo, valor);
    }

    fn estado(&self) -> u8 {
        self.comun(0x14, 1) as u8
    }

    fn ofrecidas(&self) -> u64 {
        self.poner_comun(0, 4, 0);
        let baja = self.comun(4, 4);
        self.poner_comun(0, 4, 1);
        baja | self.comun(4, 4) << 32
    }

    fn msix_activo(&self, activo: bool) {
        self.m.poner_cfg(self.devfn, self.msix + 2, 2, if activo { 0x8000 } else { 0 });
    }

    /// Reinicia, negocia lo pedido (de lo ofrecido), pone MSI-X y las colas y
    /// deja el aparato listo. El vector 0 es el de configuración y el n+1 el de
    /// la cola n.
    fn preparar(&mut self, pedir: u64, tamano: u16) -> Result<Vec<ColaPrueba>, Falla> {
        let m = self.m;
        self.poner_comun(0x14, 1, 0);
        m.poner_cfg(self.devfn, 4, 2, 0x6); // memoria y maestro del bus
        m.vectores();
        let cuantas = self.comun(0x12, 2) as u16;
        for v in 0..=u64::from(cuantas) {
            let entrada = self.tabla_msix + 16 * v;
            m.poner_mmio(entrada, 4, 0xFEE0_0000);
            m.poner_mmio(entrada + 4, 4, 0);
            m.poner_mmio(entrada + 8, 4, 0x40 + v);
            m.poner_mmio(entrada + 12, 4, 0);
        }
        self.msix_activo(true);
        self.poner_comun(0x14, 1, 1);
        self.poner_comun(0x14, 1, 3);
        self.caracteristicas = self.ofrecidas() & (pedir | VERSION_1);
        for n in 0..2 {
            self.poner_comun(8, 4, n);
            self.poner_comun(0x0C, 4, self.caracteristicas >> (32 * n) & 0xFFFF_FFFF);
        }
        self.poner_comun(0x14, 1, 11);
        exigir(self.estado() == 11, || format!("no aceptó las características {:#x}", self.caracteristicas))?;
        self.poner_comun(0x10, 2, 0);
        let mut colas = Vec::new();
        for n in 0..cuantas {
            self.poner_comun(0x16, 2, u64::from(n));
            let t = tamano.min(self.comun(0x18, 2) as u16);
            let mut c = ColaPrueba {
                indice: n,
                tamano: t,
                descriptores: m.reservar(16 * usize::from(t))?,
                conductor: m.reservar(6 + 2 * usize::from(t))?,
                aparato: m.reservar(6 + 8 * usize::from(t))?,
                empaquetada: self.caracteristicas & EMPAQUETADA != 0,
                libres: (0..t).rev().collect(),
                vuelta: true,
                vuelta_usado: true,
                ..ColaPrueba::default()
            };
            c.visto = 0;
            self.poner_comun(0x18, 2, u64::from(t));
            self.poner_comun(0x1A, 2, u64::from(n) + 1);
            self.poner_comun(0x20, 8, c.descriptores);
            self.poner_comun(0x28, 4, c.conductor);
            self.poner_comun(0x2C, 4, 0);
            self.poner_comun(0x30, 8, c.aparato);
            self.poner_comun(0x1C, 2, 1);
            colas.push(c);
        }
        self.poner_comun(0x14, 1, u64::from(LISTO));
        exigir(self.estado() == LISTO, || format!("el aparato quedó en el estado {:#x}", self.estado()))?;
        m.vectores();
        Ok(colas)
    }

    fn avisar(&self, cola: &ColaPrueba) {
        self.m.poner_mmio(self.avisos + u64::from(cola.indice) * self.paso_aviso, 2, u64::from(cola.indice));
    }

    /// Pone una petición, avisa y devuelve los bytes escritos; tiene que volver
    /// en el acto.
    fn pedir(&self, cola: &mut ColaPrueba, piezas: &[Pieza], indirecta: bool) -> Result<u32, Falla> {
        let id = cola.agregar(self.m, piezas, indirecta)?;
        self.avisar(cola);
        let usados = cola.usados(self.m)?;
        match usados.as_slice() {
            [(vuelto, largo)] if *vuelto == id => Ok(*largo),
            otro => Err(Falla::texto(format!(
                "la petición {} de la cola {} no volvió: usados {:?}, estado {:#x}",
                id,
                cola.indice,
                otro,
                self.estado()
            ))),
        }
    }
}

// ------------------------------------------------------------------------ PCI

fn pci(detalle: &mut Vec<String>) -> R {
    let m = Maquina::nueva()?;
    let (_t, _) = m.conectar(Entropia::del_nucleo())?;
    let c = Conductor::buscar(&m, 4)?;
    exigir(m.cfg(0, 0, 4) == 0x0008_1B36 && m.cfg(0, 8, 4) >> 8 == 0x060000, || {
        format!("el puente en 00:00.0 dice {:#x}", m.cfg(0, 0, 4))
    })?;
    exigir(m.cfg(c.devfn | 1, 0, 4) == u32::MAX, || "una función que no existe debe leerse en unos".into())?;
    // ECAM y puertos dicen lo mismo.
    let ecam = ECAM + u64::from(c.devfn) * 4096;
    for registro in [0u64, 4, 8, 0x10, 0x2C, 0x34, 0x3C] {
        let (a, b) = (m.mmio(ecam + registro, 4) as u32, m.cfg(c.devfn, registro as usize, 4));
        exigir(a == b, || format!("registro {:#x}: ECAM {:#x} y puertos {:#x}", registro, a, b))?;
    }
    // Tamaño del BAR como lo mide un sistema.
    let base = m.cfg(c.devfn, 0x10, 4);
    m.poner_cfg(c.devfn, 4, 2, 0);
    m.poner_cfg(c.devfn, 0x10, 4, u32::MAX);
    let tamano = !(m.cfg(c.devfn, 0x10, 4) & !0xF) + 1;
    exigir(tamano == 0x4000, || format!("el BAR 0 mide {:#x}", tamano))?;
    exigir(m.mmio(c.comun + 0x12, 2) == 0xFFFF, || "con la memoria apagada el BAR no debe responder".into())?;
    // Se mueve a otra dirección.
    let nueva = 0xD000_0000u32;
    m.poner_cfg(c.devfn, 0x10, 4, nueva);
    m.poner_cfg(c.devfn, 4, 2, 2);
    exigir(m.mmio(u64::from(nueva) + 0x12, 2) == 1 && m.mmio(u64::from(base) + 0x12, 2) == 0xFFFF, || {
        "el BAR no se mudó a la dirección nueva".into()
    })?;
    // La ventana de acceso lee la cantidad de colas sin tocar el BAR.
    let v = c.ventana;
    m.poner_cfg(c.devfn, v + 4, 1, 0);
    m.poner_cfg(c.devfn, v + 8, 4, 0x12);
    m.poner_cfg(c.devfn, v + 12, 4, 2);
    let colas = m.cfg(c.devfn, v + 16, 2);
    exigir(colas == 1, || format!("la ventana leyó {} colas", colas))?;
    // Y escribe: el estado de reconocido.
    m.poner_cfg(c.devfn, v + 8, 4, 0x14);
    m.poner_cfg(c.devfn, v + 12, 4, 1);
    m.poner_cfg(c.devfn, v + 16, 1, 1);
    exigir(m.mmio(u64::from(nueva) + 0x14, 1) == 1, || "la ventana no escribió el estado".into())?;
    detalle.push(format!("función {:02x}.0, BAR 0 de {} KiB movido de {:#x} a {:#x}", c.devfn >> 3, tamano / 1024, base, nueva));
    m.puente.apagar();
    exigir(m.bus.0.tomar().is_empty(), || "quedaron rangos en el bus al apagar el puente".into())?;
    Ok(dice("recorrió el bus, midió y movió un BAR", "ECAM = puertos, ventana leída y escrita"))
}

// --------------------------------------------------------------------- bloque

const BLOQUE: usize = 4096;
const SECTORES: u64 = 512;

struct Disco {
    datos: Arc<Mutex<Vec<u8>>>,
    vaciados: Arc<AtomicU32>,
    solo_lectura: bool,
}

impl AparatoBloques for Disco {
    fn tamano_bloque(&self) -> usize {
        BLOQUE
    }

    fn cantidad_bloques(&self) -> u64 {
        SECTORES * 512 / BLOQUE as u64
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        let r = comprobar_pedido(BLOQUE, self.cantidad_bloques(), bloque, destino.len())?;
        destino.copy_from_slice(&self.datos.tomar()[r]);
        Ok(())
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        let r = comprobar_pedido(BLOQUE, self.cantidad_bloques(), bloque, origen.len())?;
        self.datos.tomar()[r].copy_from_slice(origen);
        Ok(())
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        self.vaciados.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn solo_lectura(&self) -> bool {
        self.solo_lectura
    }
}

/// Manda una petición de bloque y devuelve (estado, datos escritos).
fn peticion_bloque(
    c: &Conductor<'_>,
    cola: &mut ColaPrueba,
    tipo: u32,
    sector: u64,
    salida: &[u8],
    entrada: usize,
    indirecta: bool,
) -> Result<(u8, Vec<u8>), Falla> {
    let m = c.m;
    let mut cabecera = [0u8; 16];
    cabecera[0..4].copy_from_slice(&tipo.to_le_bytes());
    cabecera[8..16].copy_from_slice(&sector.to_le_bytes());
    let mut piezas: Vec<Pieza> = vec![(m.poner(&cabecera)?, 16, false)];
    if !salida.is_empty() {
        piezas.push((m.poner(salida)?, salida.len() as u32, false));
    }
    let destino = m.reservar(entrada.max(1))?;
    if entrada > 0 {
        piezas.push((destino, entrada as u32, true));
    }
    let estado = m.poner(&[0xAA])?;
    piezas.push((estado, 1, true));
    c.pedir(cola, &piezas, indirecta)?;
    Ok((m.leer(estado, 1)?[0], m.leer(destino, entrada)?))
}

fn bloque_completo(detalle: &mut Vec<String>, formato: u64) -> R {
    let m = Maquina::nueva()?;
    let datos = Arc::new(Mutex::new((0..SECTORES * 512).map(|i| (i % 251) as u8).collect::<Vec<u8>>()));
    let vaciados = Arc::new(AtomicU32::new(0));
    let disco = Disco { datos: datos.clone(), vaciados: vaciados.clone(), solo_lectura: false };
    let (t, _) = m.conectar(Bloque::nuevo(Box::new(disco), "nuvarok-prueba"))?;
    let mut c = Conductor::buscar(&m, 2)?;
    let mut colas = c.preparar(formato | INDIRECTOS | INDICE_EVENTO | 0xFFFF, 8)?;
    exigir(c.caracteristicas & EMPAQUETADA == formato, || "no quedó el formato de cola pedido".into())?;
    let capacidad = m.mmio(c.propio, 4) | m.mmio(c.propio + 4, 4) << 32;
    let tamano_bloque = m.mmio(c.propio + 20, 4);
    exigir(capacidad == SECTORES && tamano_bloque == BLOQUE as u64, || {
        format!("la configuración dice {} sectores y bloques de {}", capacidad, tamano_bloque)
    })?;
    let cola = &mut colas[0];
    // Muchas peticiones seguidas para dar varias vueltas al anillo de 8.
    for vuelta in 0..10u64 {
        let patron: Vec<u8> = (0..1536u32).map(|i| (u64::from(i) + vuelta * 7) as u8).collect();
        let sector = 3 + vuelta * 5; // no alineado al bloque de 4 KiB
        let indirecta = vuelta % 2 == 1;
        let (estado, _) = peticion_bloque(&c, cola, bloque::TIPO_ESCRIBIR, sector, &patron, 0, indirecta)?;
        exigir(estado == bloque::BIEN, || format!("escribir dio el estado {}", estado))?;
        let (estado, leido) = peticion_bloque(&c, cola, bloque::TIPO_LEER, sector, &[], 1536, indirecta)?;
        exigir(estado == bloque::BIEN && leido == patron, || format!("lo leído en el sector {} no es lo escrito", sector))?;
        let p = sector as usize * 512;
        exigir(datos.tomar()[p..p + 1536] == patron[..], || "el disco no tiene lo escrito".into())?;
    }
    exigir(datos.tomar()[2 * 512] == (1024 % 251) as u8, || "una escritura tocó el sector de al lado".into())?;
    let vectores = m.vectores();
    exigir(vectores.len() == 20 && vectores.iter().all(|&v| v == 1), || format!("interrupciones MSI-X: {:?}", vectores))?;

    let (estado, _) = peticion_bloque(&c, cola, bloque::TIPO_VACIAR, 0, &[], 0, false)?;
    exigir(estado == 0 && vaciados.load(Ordering::SeqCst) == 1, || "vaciar no llegó al disco".into())?;
    let (estado, id) = peticion_bloque(&c, cola, bloque::TIPO_IDENTIFICADOR, 0, &[], 20, false)?;
    exigir(estado == 0 && id.starts_with(b"nuvarok-prueba\0"), || "el identificador no es el dado".into())?;
    let segmento = |sector: u64, n: u32| {
        let mut s = sector.to_le_bytes().to_vec();
        s.extend_from_slice(&n.to_le_bytes());
        s.extend_from_slice(&0u32.to_le_bytes());
        s
    };
    let (estado, _) = peticion_bloque(&c, cola, bloque::TIPO_DESCARTAR, 0, &segmento(8, 8), 0, false)?;
    exigir(estado == 0, || format!("descartar dio {}", estado))?;
    let (estado, _) = peticion_bloque(&c, cola, bloque::TIPO_CEROS, 0, &segmento(17, 2), 0, false)?;
    let ceros = datos.tomar()[17 * 512..19 * 512].iter().all(|&b| b == 0);
    exigir(estado == 0 && ceros, || "escribir ceros no dejó ceros".into())?;
    let (estado, _) = peticion_bloque(&c, cola, bloque::TIPO_LEER, SECTORES - 1, &[], 1024, false)?;
    exigir(estado == bloque::ERROR_DE_APARATO, || format!("leer pasado el final dio {}", estado))?;
    let (estado, _) = peticion_bloque(&c, cola, 99, 0, &[], 0, false)?;
    exigir(estado == bloque::NO_ADMITIDA, || format!("un tipo desconocido dio {}", estado))?;
    exigir(t.estado() == LISTO && t.causa().is_none(), || format!("el aparato falló: {:?}", t.causa()))?;
    detalle.push(format!("características {:#x}, error anotado: {:?}", c.caracteristicas, t.consultar(|b| b.ultimo_error().map(String::from))));

    // Uno de solo lectura rechaza escribir.
    let m = Maquina::nueva()?;
    let disco = Disco { datos: datos.clone(), vaciados, solo_lectura: true };
    let (_t, _) = m.conectar(Bloque::nuevo(Box::new(disco), "solo-lectura"))?;
    let mut c = Conductor::buscar(&m, 2)?;
    let mut colas = c.preparar(formato | u64::from(u32::MAX), 8)?;
    exigir(c.caracteristicas & bloque::caracteristica::SOLO_LECTURA != 0, || "no anunció solo lectura".into())?;
    let (estado, _) = peticion_bloque(&c, &mut colas[0], bloque::TIPO_ESCRIBIR, 0, &[0; 512], 0, false)?;
    exigir(estado == bloque::ERROR_DE_APARATO && datos.tomar()[1] == 1, || "un disco de solo lectura se escribió".into())?;
    Ok(dice("escribió y leyó por MMIO, con y sin indirectos", "vaciar, identificador, descartar, ceros y solo lectura"))
}

// ------------------------------------------------------------- interrupciones

fn interrupciones(detalle: &mut Vec<String>) -> R {
    let m = Maquina::nueva()?;
    let (t, _) = m.conectar(Entropia::del_nucleo())?;
    let mut c = Conductor::buscar(&m, 4)?;
    let mut colas = c.preparar(INDICE_EVENTO | REINICIO_DE_COLA, 8)?;
    let bufer = m.reservar(64)?;
    let pedido = [(bufer, 64u32, true)];

    // Vector enmascarado: queda pendiente y sale al desenmascarar.
    let control = c.tabla_msix + 16 + 12;
    m.poner_mmio(control, 4, 1);
    c.pedir(&mut colas[0], &pedido, false)?;
    exigir(m.vectores().is_empty(), || "interrumpió con el vector enmascarado".into())?;
    let pendientes = c.tabla_msix + 0x800;
    exigir(m.mmio(pendientes, 8) == 2, || format!("bits pendientes {:#x}", m.mmio(pendientes, 8)))?;
    m.poner_mmio(control, 4, 0);
    exigir(m.vectores() == [1] && m.mmio(pendientes, 8) == 0, || "al desenmascarar no salió el mensaje".into())?;

    // Con el índice de evento puesto lejos, no hay aviso.
    let cola = &mut colas[0];
    let evento = cola.conductor + 4 + 2 * u64::from(cola.tamano);
    m.escribir(evento, &(cola.visto.wrapping_add(3)).to_le_bytes())?;
    cola.agregar(&m, &pedido, false)?;
    c.avisar(cola);
    exigir(m.vectores().is_empty(), || "avisó antes del índice de evento".into())?;
    cola.usados(&m)?;

    // INTx con el registro de interrupción.
    c.msix_activo(false);
    c.pedir(cola, &pedido, false)?;
    exigir(m.linea.0.load(Ordering::SeqCst) == 1, || "la línea INTx no subió".into())?;
    let isr = m.mmio(c.isr, 1);
    exigir(isr == 1 && m.linea.0.load(Ordering::SeqCst) == 0, || format!("registro {:#x} y la línea no bajó", isr))?;
    exigir(m.vectores().is_empty(), || "mandó un MSI-X apagado".into())?;
    c.msix_activo(true);

    // Reinicio de una cola sola y vuelta a activarla.
    c.poner_comun(0x16, 2, 0);
    c.poner_comun(0x3A, 2, 1);
    exigir(c.comun(0x1C, 2) == 0 && c.comun(0x3A, 2) == 0, || "la cola no quedó apagada".into())?;
    let mut nueva = ColaPrueba {
        tamano: 4,
        descriptores: m.reservar(64)?,
        conductor: m.reservar(14)?,
        aparato: m.reservar(38)?,
        libres: (0..4).rev().collect(),
        ..ColaPrueba::default()
    };
    c.poner_comun(0x18, 2, 4);
    c.poner_comun(0x1A, 2, 1);
    c.poner_comun(0x20, 8, nueva.descriptores);
    c.poner_comun(0x28, 8, nueva.conductor);
    c.poner_comun(0x30, 8, nueva.aparato);
    c.poner_comun(0x1C, 2, 1);
    c.pedir(&mut nueva, &pedido, false)?;
    exigir(t.causa().is_none(), || format!("{:?}", t.causa()))?;
    detalle.push(format!("azar entregado: {} bytes", t.consultar(|e| e.entregados())));
    Ok(dice("probó cada camino de interrupción", "pendiente, supresión, INTx/ISR y cola reiniciada"))
}

// ------------------------------------------------------------------------ red

fn red(detalle: &mut Vec<String>) -> R {
    let conmutador = Conmutador::nuevo();
    let (ma, mb) = (Maquina::nueva()?, Maquina::nueva()?);
    let (mac_a, mac_b) = ([0x02, 0, 0, 0, 0, 0x0A], [0x02, 0, 0, 0, 0, 0x0B]);
    let (pa, pb) = (conmutador.puerto(), conmutador.puerto());
    let (ta, _) = ma.conectar(Red::nueva(pa.clone(), mac_a, 1500))?;
    let (tb, _) = mb.conectar(Red::nueva(pb.clone(), mac_b, 1500))?;
    let ra: Arc<dyn Receptor> = ta.clone();
    let rb: Arc<dyn Receptor> = tb.clone();
    pa.conectar(Arc::downgrade(&ra));
    pb.conectar(Arc::downgrade(&rb));
    let mut ca = Conductor::buscar(&ma, 1)?;
    let mut cb = Conductor::buscar(&mb, 1)?;
    let mut colas_a = ca.preparar(u64::from(u32::MAX), 32)?;
    let mut colas_b = cb.preparar(u64::from(u32::MAX) | EMPAQUETADA, 32)?;
    let leida: Vec<u8> = (0..6).map(|k| mb.mmio(cb.propio + k, 1) as u8).collect();
    exigir(leida == mac_b && mb.mmio(cb.propio + 6, 2) == 1, || format!("MAC {:?} en la configuración", leida))?;

    // B ofrece búferes chicos: la trama larga se reparte entre varios.
    let bufers: Vec<u64> = (0..6).map(|_| mb.reservar(512)).collect::<Result<_, _>>()?;
    for &b in &bufers {
        colas_b[0].agregar(&mb, &[(b, 512, true)], false)?;
    }
    cb.avisar(&colas_b[0]);
    let trama = |destino: [u8; 6], origen: [u8; 6], largo: usize| {
        let mut t = destino.to_vec();
        t.extend_from_slice(&origen);
        t.extend_from_slice(&[0x88, 0xB5]);
        t.extend((14..largo).map(|i| i as u8));
        t
    };
    let larga = trama(mac_b, mac_a, 1200);
    let enviar = |trama: &[u8], cola: &mut ColaPrueba| -> Result<(), Falla> {
        let mut p = vec![0u8; 12];
        p.extend_from_slice(trama);
        let d = ma.poner(&p)?;
        ca.pedir(cola, &[(d, p.len() as u32, false)], false)?;
        Ok(())
    };
    enviar(&larga, &mut colas_a[1])?;
    let usados = colas_b[0].usados(&mb)?;
    exigir(usados.len() == 3, || format!("la trama de 1200 ocupó {} búferes de 512", usados.len()))?;
    let mut junta = Vec::new();
    for (k, &(_, largo)) in usados.iter().enumerate() {
        junta.extend(mb.leer(bufers[k], largo as usize)?);
    }
    exigir(junta.len() == 1212 && junta[10] == 3 && junta[12..] == larga[..], || "lo recibido no es lo enviado".into())?;

    // Una trama a otra dirección no pasa el filtro; la de difusión sí.
    enviar(&trama([0x02, 0, 0, 0, 0, 0x0C], mac_a, 60), &mut colas_a[1])?;
    exigir(colas_b[0].usados(&mb)?.is_empty(), || "entró una trama para otro".into())?;
    enviar(&trama([0xFF; 6], mac_a, 60), &mut colas_a[1])?;
    exigir(colas_b[0].usados(&mb)?.len() == 1, || "no entró la difusión".into())?;

    // Modo promiscuo por la cola de control.
    let orden = mb.poner(&[0, 0, 1])?;
    let respuesta = mb.poner(&[0xAA])?;
    cb.pedir(&mut colas_b[2], &[(orden, 3, false), (respuesta, 1, true)], false)?;
    exigir(mb.leer(respuesta, 1)?[0] == 0, || "rechazó el modo promiscuo".into())?;
    enviar(&trama([0x02, 0, 0, 0, 0, 0x0C], mac_a, 60), &mut colas_a[1])?;
    exigir(colas_b[0].usados(&mb)?.len() == 1, || "en promiscuo no entró la trama".into())?;
    // Sin búferes: la trama espera y entra cuando se ofrecen.
    for _ in 0..2 {
        enviar(&larga, &mut colas_a[1])?;
    }
    colas_b[0].usados(&mb)?;
    for _ in 0..6 {
        let d = mb.reservar(512)?;
        colas_b[0].agregar(&mb, &[(d, 512, true)], false)?;
    }
    cb.avisar(&colas_b[0]);
    exigir(!colas_b[0].usados(&mb)?.is_empty(), || "las tramas en espera no entraron".into())?;
    let cuentas = tb.consultar(|r| r.cuentas);
    detalle.push(format!("A: {:?}", ta.consultar(|r| r.cuentas)));
    detalle.push(format!("B: {:?}", cuentas));
    exigir(tb.causa().is_none() && ta.causa().is_none(), || format!("{:?} {:?}", ta.causa(), tb.causa()))?;
    Ok(dice("pasó tramas de una máquina a otra", "unión de búferes, filtro, control y espera"))
}

// ------------------------------------------------------------- consola y azar

fn consola_y_azar(detalle: &mut Vec<String>) -> R {
    let m = Maquina::nueva()?;
    let (t, _) = m.conectar(Consola::nueva(80, 25))?;
    let (azar, _) = m.conectar(Entropia::del_nucleo())?;
    let mut c = Conductor::buscar(&m, 3)?;
    // Escritura de emergencia, antes de preparar nada.
    m.poner_mmio(c.propio + 8, 4, u64::from(b'!'));
    let mut colas = c.preparar(u64::from(u32::MAX), 8)?;
    exigir(m.mmio(c.propio, 2) == 80 && m.mmio(c.propio + 2, 2) == 25, || "tamaño de consola".into())?;
    let texto = m.poner(b"hola desde el invitado")?;
    c.pedir(&mut colas[1], &[(texto, 22, false)], false)?;
    let salida = t.tomar_salida();
    exigir(salida == b"!hola desde el invitado", || format!("salida {:?}", salida))?;
    // Entrada: se guarda hasta que haya búfer.
    exigir(t.teclear(b"ls -l\n") == 6, || "no aceptó lo tecleado".into())?;
    let bufer = m.reservar(64)?;
    let largo = c.pedir(&mut colas[0], &[(bufer, 64, true)], false)?;
    exigir(largo == 6 && m.leer(bufer, 6)? == b"ls -l\n", || "la entrada no llegó".into())?;
    m.vectores();
    t.cambiar_tamano(132, 50);
    exigir(m.vectores() == [0] && m.mmio(c.propio, 2) == 132, || "no avisó el cambio de tamaño".into())?;

    let mut c = Conductor::buscar(&m, 4)?;
    let mut colas = c.preparar(0, 8)?;
    let mut muestras = Vec::new();
    for _ in 0..2 {
        let d = m.reservar(32)?;
        let n = c.pedir(&mut colas[0], &[(d, 32, true)], false)?;
        exigir(n == 32, || format!("virtio-rng dio {} bytes", n))?;
        muestras.push(m.leer(d, 32)?);
    }
    exigir(muestras[0] != muestras[1] && muestras[0].iter().any(|&b| b != 0), || "el azar se repite".into())?;
    detalle.push(format!("azar: {} bytes; primeros {:02x?}", azar.consultar(|e| e.entregados()), &muestras[0][..8]));
    Ok(dice("escribió y leyó la consola y pidió azar", "dos aparatos en el mismo bus"))
}

// ---------------------------------------------------------------------- globo

#[derive(Default)]
struct Avisos(Mutex<Vec<(u8, u64, u64)>>);

impl AvisoMemoria for Avisos {
    fn inflada(&self, d: u64, l: u64) {
        self.0.tomar().push((0, d, l));
    }
    fn desinflada(&self, d: u64, l: u64) {
        self.0.tomar().push((1, d, l));
    }
    fn libre(&self, d: u64, l: u64) {
        self.0.tomar().push((2, d, l));
    }
}

fn globo_completo(detalle: &mut Vec<String>) -> R {
    let m = Maquina::nueva()?;
    let avisos = Arc::new(Avisos::default());
    let (t, _) = m.conectar(Globo::nuevo(Some(avisos.clone())))?;
    let mut c = Conductor::buscar(&m, 5)?;
    let mut colas = c.preparar(u64::from(u32::MAX), 8)?;
    t.pedir(3);
    exigir(m.vectores() == [0] && m.mmio(c.propio, 4) == 3, || "no avisó el pedido de páginas".into())?;
    let lista: Vec<u8> = [0x200u32, 0x201, 0x300].iter().flat_map(|p| p.to_le_bytes()).collect();
    let d = m.poner(&lista)?;
    c.pedir(&mut colas[0], &[(d, 12, false)], false)?;
    m.poner_mmio(c.propio + 4, 4, 3);
    c.pedir(&mut colas[1], &[(d, 4, false)], false)?;
    exigir(t.consultar(|g| g.ocupadas()) == 3, || "no anotó las páginas en el globo".into())?;
    let vistos = avisos.0.tomar().clone();
    exigir(vistos == [(0, 0x20_0000, 0x2000), (0, 0x30_0000, 0x1000), (1, 0x20_0000, 0x1000)], || format!("avisos {:x?}", vistos))?;

    // Estadísticas: el búfer queda retenido hasta que se piden otras.
    let mut e = Vec::new();
    for (etiqueta, valor) in [(4u16, 123_456u64), (5, 999_999)] {
        e.extend_from_slice(&etiqueta.to_le_bytes());
        e.extend_from_slice(&valor.to_le_bytes());
    }
    let d = m.poner(&e)?;
    colas[2].agregar(&m, &[(d, 20, false)], false)?;
    c.avisar(&colas[2]);
    let (entregas, leidas) = t.consultar(|g| (g.estadisticas().0, g.estadisticas().1.to_vec()));
    exigir(entregas == 1 && leidas == [(4, 123_456), (5, 999_999)], || format!("estadísticas {:?}", leidas))?;
    exigir(colas[2].usados(&m)?.is_empty(), || "devolvió el búfer sin que se pidiera".into())?;
    exigir(t.pedir_estadisticas() && colas[2].usados(&m)?.len() == 1, || "no pidió estadísticas nuevas".into())?;

    // Informe de libres (cola 4) y pista (cola 3).
    avisos.0.tomar().clear();
    c.pedir(&mut colas[4], &[(0x10_0000, 0x4000, true)], false)?;
    t.pedir_libres();
    let orden = m.mmio(c.propio + 8, 4) as u32;
    exigir(orden > globo::ORDEN_TERMINADO, || format!("orden de pista {}", orden))?;
    let inicio = m.poner(&orden.to_le_bytes())?;
    let fin = m.poner(&globo::ORDEN_PARAR.to_le_bytes())?;
    c.pedir(&mut colas[3], &[(inicio, 4, false)], false)?;
    c.pedir(&mut colas[3], &[(0x18_0000, 0x2000, true)], false)?;
    c.pedir(&mut colas[3], &[(fin, 4, false)], false)?;
    exigir(m.mmio(c.propio + 8, 4) as u32 == globo::ORDEN_TERMINADO, || "la pista no terminó".into())?;
    let vistos = avisos.0.tomar().clone();
    exigir(vistos == [(2, 0x10_0000, 0x4000), (2, 0x18_0000, 0x2000)], || format!("libres {:x?}", vistos))?;
    exigir(t.causa().is_none(), || format!("{:?}", t.causa()))?;
    detalle.push(format!("{} KiB informados libres", t.consultar(|g| g.libres()) / 1024));
    Ok(dice("infló, desinfló, leyó estadísticas", "y recibió las páginas libres por informe y por pista"))
}

// -------------------------------------------------------------------- entrada

fn entradas(_detalle: &mut Vec<String>) -> R {
    let m = Maquina::nueva()?;
    let (t, _) = m.conectar(Entrada::nueva(Clase::Teclado))?;
    let mut c = Conductor::buscar(&m, 18)?;
    let mut colas = c.preparar(0, 16)?;
    m.poner_mmio(c.propio, 1, 1);
    let largo = m.mmio(c.propio + 2, 1);
    let nombre: Vec<u8> = (0..largo).map(|k| m.mmio(c.propio + 8 + k, 1) as u8).collect();
    exigir(nombre == b"Nuvarok teclado virtual", || format!("nombre {:?}", nombre))?;
    // Las teclas que ofrece: el bit 30 es la A.
    m.poner_mmio(c.propio, 1, 0x11);
    m.poner_mmio(c.propio + 1, 1, 1);
    exigir(m.mmio(c.propio + 2, 1) == 32 && m.mmio(c.propio + 8 + 3, 1) & 0x40 != 0, || "mapa de teclas".into())?;
    let bufers: Vec<u64> = (0..2).map(|_| m.reservar(8)).collect::<Result<_, _>>()?;
    // Con un solo búfer el grupo (tecla y sincronización) espera entero.
    colas[0].agregar(&m, &[(bufers[0], 8, true)], false)?;
    c.avisar(&colas[0]);
    t.tecla(30, true);
    exigir(colas[0].usados(&m)?.is_empty(), || "entregó medio grupo".into())?;
    colas[0].agregar(&m, &[(bufers[1], 8, true)], false)?;
    c.avisar(&colas[0]);
    exigir(colas[0].usados(&m)?.len() == 2, || "no entregó el grupo".into())?;
    exigir(m.leer(bufers[0], 8)? == [1, 0, 30, 0, 1, 0, 0, 0] && m.leer(bufers[1], 8)? == [0; 8], || "eventos".into())?;
    // Luces por la cola de estado.
    let led = m.poner(&[entrada::EV_LED as u8, 0, 1, 0, 1, 0, 0, 0])?;
    c.pedir(&mut colas[1], &[(led, 8, false)], false)?;
    exigir(t.consultar(|e| e.luces()) == 2, || "no encendió la luz de mayúsculas".into())?;

    let m = Maquina::nueva()?;
    let (t, _) = m.conectar(Entrada::nueva(Clase::Tableta))?;
    let mut c = Conductor::buscar(&m, 18)?;
    let mut colas = c.preparar(0, 16)?;
    m.poner_mmio(c.propio, 1, 0x12);
    m.poner_mmio(c.propio + 1, 1, 0);
    exigir(m.mmio(c.propio + 12, 4) == u64::from(entrada::MAXIMO_ABSOLUTO), || "máximo del eje X".into())?;
    let bufers: Vec<u64> = (0..3).map(|_| m.reservar(8)).collect::<Result<_, _>>()?;
    for &b in &bufers {
        colas[0].agregar(&m, &[(b, 8, true)], false)?;
    }
    t.posicion(100, 200);
    exigir(colas[0].usados(&m)?.len() == 3 && m.leer(bufers[1], 8)? == [3, 0, 1, 0, 200, 0, 0, 0], || "posición".into())?;
    Ok(dice("leyó la configuración y recibió eventos", "teclado con luces y tableta absoluta"))
}

// ------------------------------------------------------------------- gráficos

fn orden_video(tipo: u32, cerca: u64, campos: &[u32]) -> Vec<u8> {
    let mut v = vec![0u8; 24];
    v[0..4].copy_from_slice(&tipo.to_le_bytes());
    if cerca != 0 {
        v[4] = 1;
        v[8..16].copy_from_slice(&cerca.to_le_bytes());
    }
    v.extend(campos.iter().flat_map(|c| c.to_le_bytes()));
    v
}

fn graficos(_detalle: &mut Vec<String>) -> R {
    let m = Maquina::nueva()?;
    let (t, _) = m.conectar(Video::nuevo(&[(64, 32)]))?;
    let mut c = Conductor::buscar(&m, 16)?;
    let mut colas = c.preparar(0, 16)?;
    let mut mandar = |orden: Vec<u8>, esperado: u32| -> Result<Vec<u8>, Falla> {
        let d = m.poner(&orden)?;
        let r = m.reservar(512)?;
        c.pedir(&mut colas[0], &[(d, orden.len() as u32, false), (r, 408, true)], false)?;
        let respuesta = m.leer(r, 408)?;
        let tipo = u32::from_le_bytes([respuesta[0], respuesta[1], respuesta[2], respuesta[3]]);
        exigir(tipo == esperado, || format!("la orden {:#x} respondió {:#x} y se esperaba {:#x}", orden[0], tipo, esperado))?;
        Ok(respuesta)
    };
    let salidas = mandar(orden_video(video::PEDIR_SALIDAS, 0, &[]), video::BIEN_SALIDAS)?;
    exigir(salidas[32] == 64 && salidas[36] == 32 && salidas[40] == 1, || "el modo de la salida 0".into())?;
    mandar(orden_video(video::CREAR_2D, 0, &[7, 1, 64, 32]), video::BIEN)?;
    // Respaldo en dos tramos separados.
    let pixeles: Vec<u8> = (0..64 * 32 * 4u32).map(|i| (i % 253) as u8).collect();
    let (a, b) = (m.poner(&pixeles[..3000])?, m.poner(&pixeles[3000..])?);
    let resto = pixeles.len() as u32 - 3000;
    mandar(orden_video(video::DAR_RESPALDO, 0, &[7, 2, a as u32, 0, 3000, 0, b as u32, 0, resto, 0]), video::BIEN)?;
    mandar(orden_video(video::TRANSFERIR_2D, 0, &[0, 0, 64, 32, 0, 0, 7, 0]), video::BIEN)?;
    mandar(orden_video(video::PONER_SALIDA, 0, &[0, 0, 64, 32, 0, 7]), video::BIEN)?;
    let r = mandar(orden_video(video::MOSTRAR, 77, &[0, 0, 64, 32, 7, 0]), video::BIEN)?;
    exigir(r[4] == 1 && r[8] == 77, || "no devolvió la cerca".into())?;
    let s = t.consultar(|v| v.superficie(0)).ok_or_else(|| Falla::texto("la salida no tiene superficie"))?;
    exigir(s.ancho == 64 && s.alto == 32 && s.pixeles == pixeles && s.version == 2, || format!("superficie versión {}", s.version))?;
    mandar(orden_video(video::MOSTRAR, 0, &[0, 0, 64, 32, 8, 0]), video::RECURSO_INVALIDO)?;
    mandar(orden_video(video::CREAR_2D, 0, &[9, 1, 100_000, 100_000]), video::PARAMETRO_INVALIDO)?;
    mandar(orden_video(video::TRANSFERIR_2D, 0, &[60, 0, 64, 32, 0, 0, 7, 0]), video::PARAMETRO_INVALIDO)?;
    mandar(orden_video(video::PONER_SALIDA, 0, &[0, 0, 64, 32, 5, 7]), video::SALIDA_INVALIDA)?;
    mandar(orden_video(video::SOLTAR, 0, &[7, 0]), video::BIEN)?;
    exigir(t.consultar(|v| v.superficie(0)).is_none(), || "la superficie sobrevivió al recurso".into())?;
    exigir(t.causa().is_none(), || format!("{:?}", t.causa()))?;
    Ok(dice("creó un recurso, lo llenó desde la memoria del invitado y lo mostró", "64×32 leídos iguales; errores con su código"))
}

// ---------------------------------------------------------------------- vsock

fn sockets(detalle: &mut Vec<String>) -> R {
    const CID: u64 = 3;
    let m = Maquina::nueva()?;
    let (t, _) = m.conectar(Vsock::nuevo(CID))?;
    let mut c = Conductor::buscar(&m, 19)?;
    let mut colas = c.preparar(0, 32)?;
    exigir(m.mmio(c.propio, 8) == CID, || "la dirección del invitado".into())?;
    let mut bufers = Vec::new();
    for _ in 0..16 {
        let d = m.reservar(4096)?;
        let id = colas[0].agregar(&m, &[(d, 4096, true)], false)?;
        bufers.push((id, d));
    }
    c.avisar(&colas[0]);
    // Lo que el invitado recibió desde la última vez.
    let recibidos = |cola: &mut ColaPrueba, bufers: &[(u16, u64)]| -> Result<Vec<(Cabecera, Vec<u8>)>, Falla> {
        let mut v = Vec::new();
        for (id, largo) in cola.usados(&m)? {
            let d = bufers.iter().rfind(|b| b.0 == id).map(|b| b.1).ok_or_else(|| Falla::texto("búfer desconocido"))?;
            let bytes = m.leer(d, largo as usize)?;
            let mut h = [0u8; vsock::LARGO_CABECERA];
            h.copy_from_slice(&bytes[..vsock::LARGO_CABECERA]);
            v.push((Cabecera::de(&h), bytes[vsock::LARGO_CABECERA..].to_vec()));
        }
        Ok(v)
    };
    let mandar = |cola: &mut ColaPrueba, op: u16, origen: u32, destino: u32, datos: &[u8]| -> Result<(), Falla> {
        let h = Cabecera {
            origen_cid: CID,
            destino_cid: vsock::CID_ANFITRION,
            origen_puerto: origen,
            destino_puerto: destino,
            largo: datos.len() as u32,
            tipo: vsock::TIPO_FLUJO,
            operacion: op,
            reserva: 65536,
            ..Cabecera::default()
        };
        let mut p = h.en_bytes().to_vec();
        p.extend_from_slice(datos);
        let d = m.poner(&p)?;
        c.pedir(cola, &[(d, p.len() as u32, false)], false)?;
        Ok(())
    };
    // Sin nadie escuchando: la corta.
    mandar(&mut colas[1], vsock::OP_PEDIR, 1000, 22, &[])?;
    let r = recibidos(&mut colas[0], &bufers)?;
    exigir(r.len() == 1 && r[0].0.operacion == vsock::OP_CORTAR, || format!("{:?}", r))?;
    t.escuchar(22);
    mandar(&mut colas[1], vsock::OP_PEDIR, 1001, 22, &[])?;
    let r = recibidos(&mut colas[0], &bufers)?;
    exigir(r.len() == 1 && r[0].0.operacion == vsock::OP_ACEPTAR, || format!("{:?}", r))?;
    let conexion = t.aceptar().ok_or_else(|| Falla::texto("el anfitrión no vio la conexión"))?;
    mandar(&mut colas[1], vsock::OP_DATOS, 1001, 22, b"del invitado")?;
    let mut b = [0u8; 64];
    let n = t.recibir(conexion, &mut b);
    exigir(&b[..n] == b"del invitado", || "no llegó al anfitrión".into())?;
    exigir(t.enviar(conexion, b"del anfitrion") == 13, || "no aceptó el envío".into())?;
    let r = recibidos(&mut colas[0], &bufers)?;
    exigir(r.len() == 1 && r[0].1 == b"del anfitrion", || format!("{:?}", r))?;
    t.cerrar(conexion);
    let r = recibidos(&mut colas[0], &bufers)?;
    exigir(r.len() == 1 && r[0].0.operacion == vsock::OP_CERRAR, || format!("{:?}", r))?;
    // El anfitrión conecta con el invitado.
    let otra = t.llamar(5000).ok_or_else(|| Falla::texto("no abrió la conexión"))?;
    let r = recibidos(&mut colas[0], &bufers)?;
    exigir(r.len() == 1 && r[0].0.operacion == vsock::OP_PEDIR && r[0].0.destino_puerto == 5000, || format!("{:?}", r))?;
    exigir(t.consultar(|v| v.estado(otra)) == EstadoConexion::Pidiendo, || "estado al pedir".into())?;
    mandar(&mut colas[1], vsock::OP_ACEPTAR, 5000, otra.anfitrion, &[])?;
    exigir(t.consultar(|v| v.estado(otra)) == EstadoConexion::Abierta, || "no quedó abierta".into())?;
    mandar(&mut colas[1], vsock::OP_CORTAR, 5000, otra.anfitrion, &[])?;
    exigir(t.consultar(|v| v.estado(otra)) == EstadoConexion::Cerrada, || "no se cortó".into())?;
    exigir(t.causa().is_none(), || format!("{:?}", t.causa()))?;
    detalle.push(format!("puertos {} → {} y {} → {}", conexion.invitado, conexion.anfitrion, otra.anfitrion, otra.invitado));
    Ok(dice("abrió, usó y cerró conexiones en los dos sentidos", "y rechazó la de un puerto cerrado"))
}

// --------------------------------------------------------------------- hostil

/// Deja el aparato recién preparado, le hace `ataque` y avisa la cola 0: tiene
/// que pedir reinicio con su causa.
fn atacar(
    c: &mut Conductor<'_>,
    t: &Transporte<Bloque>,
    formato: u64,
    nombre: &str,
    detalle: &mut Vec<String>,
    ataque: impl FnOnce(&Maquina, &mut ColaPrueba) -> Result<(), Falla>,
) -> Result<(), Falla> {
    let mut colas = c.preparar(formato | INDIRECTOS | INDICE_EVENTO, 8)?;
    ataque(c.m, &mut colas[0])?;
    c.avisar(&colas[0]);
    let causa = t.causa().ok_or_else(|| Falla::texto(format!("«{}» no dejó causa", nombre)))?;
    exigir(c.estado() & NECESITA_REINICIO != 0, || format!("«{}»: estado {:#x}", nombre, c.estado()))?;
    exigir(c.m.vectores().contains(&0), || format!("«{}» no avisó por el vector de configuración", nombre))?;
    detalle.push(format!("{}: {}", nombre, causa));
    Ok(())
}

fn hostil(detalle: &mut Vec<String>) -> R {
    let m = Maquina::nueva()?;
    let datos = Arc::new(Mutex::new(vec![0x5Au8; (SECTORES * 512) as usize]));
    let disco = Disco { datos: datos.clone(), vaciados: Arc::default(), solo_lectura: false };
    let (t, _) = m.conectar(Bloque::nuevo(Box::new(disco), "hostil"))?;
    let mut c = Conductor::buscar(&m, 2)?;
    let publicar = |m: &Maquina, q: &ColaPrueba, cabeza: u16, indice: u16| -> Result<(), Falla> {
        m.escribir(q.conductor + 4, &cabeza.to_le_bytes())?;
        m.escribir(q.conductor + 2, &indice.to_le_bytes())
    };
    let crudo = |m: &Maquina, q: &ColaPrueba, n: u64, d: [u8; 16]| m.escribir(q.descriptores + 16 * n, &d);

    atacar(&mut c, &t, 0, "cabeza fuera de la cola", detalle, |m, q| publicar(m, q, 200, 1))?;
    atacar(&mut c, &t, 0, "índice disponible absurdo", detalle, |m, q| publicar(m, q, 0, 5000))?;
    atacar(&mut c, &t, 0, "cadena en círculo", detalle, |m, q| {
        crudo(m, q, 0, descriptor(0x1000, 16, 1, 1))?;
        crudo(m, q, 1, descriptor(0x1000, 16, 1, 0))?;
        publicar(m, q, 0, 1)
    })?;
    atacar(&mut c, &t, 0, "siguiente fuera de la tabla", detalle, |m, q| {
        crudo(m, q, 0, descriptor(0x1000, 16, 1, 999))?;
        publicar(m, q, 0, 1)
    })?;
    atacar(&mut c, &t, 0, "dirección fuera de la memoria", detalle, |m, q| {
        q.agregar(m, &[(0xFFFF_FFFF_FFF0, 16, false), (0x1000, 1, true)], false).map(drop)
    })?;
    atacar(&mut c, &t, 0, "indirecta dentro de indirecta", detalle, |m, q| {
        let tabla = m.poner(&descriptor(0x1000, 16, 4, 0))?;
        crudo(m, q, 0, descriptor(tabla, 16, 4, 0))?;
        publicar(m, q, 0, 1)
    })?;
    atacar(&mut c, &t, 0, "indirecta de 4 GiB", detalle, |m, q| {
        crudo(m, q, 0, descriptor(0x1000, 0xFFFF_FFF0, 4, 0))?;
        publicar(m, q, 0, 1)
    })?;
    atacar(&mut c, &t, 0, "petición sin byte de estado", detalle, |m, q| {
        let d = m.reservar(16)?;
        q.agregar(m, &[(d, 16, false)], false).map(drop)
    })?;
    atacar(&mut c, &t, 0, "legible después de escribible", detalle, |m, q| {
        q.agregar(m, &[(0x1000, 1, true), (0x1000, 16, false)], false).map(drop)
    })?;
    atacar(&mut c, &t, EMPAQUETADA, "empaquetada que no termina", detalle, |m, q| {
        for n in 0..8 {
            crudo(m, q, n, descriptor(0x1000, 16, 0, 1 | 1 << 7))?;
        }
        Ok(())
    })?;

    // Configuraciones absurdas de una cola.
    for (nombre, tamano, desplazar) in [("tamaño 7", 7u64, 0u64), ("tamaño 4096", 4096, 0), ("tabla sin alinear", 8, 4)] {
        c.poner_comun(0x14, 1, 0);
        c.poner_comun(0x14, 1, 3);
        c.poner_comun(8, 4, 1);
        c.poner_comun(0x0C, 4, 1);
        c.poner_comun(0x14, 1, 11);
        c.poner_comun(0x16, 2, 0);
        c.poner_comun(0x18, 2, tamano);
        c.poner_comun(0x20, 8, 0x10000 + desplazar);
        c.poner_comun(0x28, 8, 0x20000);
        c.poner_comun(0x30, 8, 0x30000);
        c.poner_comun(0x1C, 2, 1);
        let causa = t.causa().ok_or_else(|| Falla::texto(format!("«{}» se aceptó", nombre)))?;
        exigir(c.comun(0x1C, 2) == 0, || format!("«{}» activó la cola", nombre))?;
        detalle.push(format!("{}: {}", nombre, causa));
    }
    // Sin VERSION_1 no se aceptan las características.
    c.poner_comun(0x14, 1, 0);
    c.poner_comun(0x14, 1, 11);
    exigir(c.estado() & 8 == 0, || "aceptó sin VERSION_1".into())?;
    // Una cola que no existe y un aviso fuera de rango.
    c.poner_comun(0x16, 2, 40);
    exigir(c.comun(0x18, 2) == 0, || "una cola inexistente tiene tamaño".into())?;
    m.poner_mmio(c.avisos + 4 * 100, 2, 100);

    // El disco no se tocó y, reiniciado, el aparato vuelve a trabajar.
    exigir(datos.tomar().iter().all(|&b| b == 0x5A), || "un ataque escribió el disco".into())?;
    let mut colas = c.preparar(INDIRECTOS, 8)?;
    exigir(t.causa().is_none(), || "la causa sobrevivió al reinicio".into())?;
    let (estado, leido) = peticion_bloque(&c, &mut colas[0], bloque::TIPO_LEER, 0, &[], 512, false)?;
    exigir(estado == 0 && leido == [0x5A; 512], || "tras reiniciar no lee".into())?;
    Ok(dice("13 ataques dejaron el aparato pidiendo reinicio con su causa", "sin pánico, disco intacto y vivo tras reiniciar"))
}

// ------------------------------------------------------------- invitados reales

// Invitado PVH de 32 bits cargado en 1 MiB; la primera letra de su línea de
// órdenes elige la prueba: `b` (bloque) o `n` (red). Las direcciones absolutas
// se calculan como distancia al principio más 1 MiB, así el código no depende
// de dónde quede enlazado dentro de este programa. Deja sus resultados en
// 0x90000 (palabras de 32 bits) y apaga por ACPI. Usa en memoria: 0x6000 (IDTR
// y variables), 0x30000 y 0x31000 (colas), 0x40000 a 0x45FFF (búferes) y
// 0x70000 (IDT).
core::arch::global_asm!(
    r#"
    .pushsection .rodata.invitado_virtio, "a"
    .globl virtio_invitado_inicio
    .globl virtio_invitado_fin
virtio_invitado_inicio:
.Lvi0:
    .code32
    cli
    cld
    movl $0x80000, %esp
    movl 24(%ebx), %esi
    movzbl (%esi), %ebp
    xorl %eax, %eax
92:  movl $(.Lvi_inesperada - .Lvi0 + 0x100000), %edx
    call .Lvi_puerta
    incl %eax
    cmpl $256, %eax
    jne 92b
    movl $0x41, %eax
    movl $(.Lvi_h1 - .Lvi0 + 0x100000), %edx
    call .Lvi_puerta
    movl $0x42, %eax
    movl $(.Lvi_h2 - .Lvi0 + 0x100000), %edx
    call .Lvi_puerta
    movw $0x7FF, 0x6000
    movl $0x70000, 0x6002
    lidtl 0x6000
    movb $0xFF, %al
    outb %al, $0x21
    outb %al, $0xA1
    movl $0x1FF, 0xFEE000F0
    xorl %eax, %eax
    movl $0x90000, %edi
    movl $16, %ecx
    rep stosl
    movl $0x30000, %edi
    movl $0x800, %ecx
    rep stosl

    # Busca el aparato en el bus 0: virtio-blk (0x1042) o virtio-net (0x1041).
    movl $0x10421AF4, 0x6100
    cmpl $'n', %ebp
    jne 2f
    movl $0x10411AF4, 0x6100
2:  movl $0x80000000, %edi
3:  xorl %eax, %eax
    call .Lvi_leer
    cmpl 0x6100, %eax
    je 4f
    addl $0x800, %edi
    cmpl $0x80010000, %edi
    jne 3b
    jmp .Lvi_salir
4:  movl $1, 0x90000

    # Recorre las capacidades: común, avisos, configuración propia y MSI-X.
    movl $0x10, %eax
    call .Lvi_leer
    andl $0xFFFFFFF0, %eax
    movl %eax, 0x6118
    movl $0x34, %eax
    call .Lvi_leer
    movzbl %al, %esi
5:  testl %esi, %esi
    jz 9f
    movl %esi, %eax
    call .Lvi_leer
    movl %eax, %ebx
    cmpb $0x09, %al
    jne 7f
    movl %ebx, %ecx
    shrl $24, %ecx
    leal 8(%esi), %eax
    call .Lvi_leer
    addl 0x6118, %eax
    cmpb $1, %cl
    jne 6f
    movl %eax, 0x6104
6:  cmpb $4, %cl
    jne 61f
    movl %eax, 0x6110
61: cmpb $2, %cl
    jne 8f
    movl %eax, 0x6108
    leal 16(%esi), %eax
    call .Lvi_leer
    movl %eax, 0x610C
    jmp 8f
7:  cmpb $0x11, %al
    jne 8f
    movl %ebx, %ecx
    orl $0x80000000, %ecx
    movl %esi, %eax
    call .Lvi_poner
    leal 4(%esi), %eax
    call .Lvi_leer
    movl %eax, %ecx
    andl $7, %ecx
    andl $0xFFFFFFF8, %eax
    pushl %eax
    leal 0x10(,%ecx,4), %eax
    call .Lvi_leer
    andl $0xFFFFFFF0, %eax
    popl %edx
    addl %edx, %eax
    movl %eax, 0x6114
8:  movzbl %bh, %esi
    jmp 5b

9:  movl $4, %eax               # memoria y maestro del bus
    movl $6, %ecx
    call .Lvi_poner
    # Vectores 0x40 (configuración), 0x41 (cola 0) y 0x42 (cola 1).
    movl 0x6114, %edi
    xorl %ecx, %ecx
93: movl $0xFEE00000, (%edi)
    movl $0, 4(%edi)
    leal 0x40(%ecx), %eax
    movl %eax, 8(%edi)
    movl $0, 12(%edi)
    addl $16, %edi
    incl %ecx
    cmpl $3, %ecx
    jne 93b

    movl 0x6104, %esi
    movb $0, 0x14(%esi)
    movb $1, 0x14(%esi)
    movb $3, 0x14(%esi)
    movl $1, 0x08(%esi)         # VERSION_1
    movl $1, 0x0C(%esi)
    movl $0, 0x08(%esi)
    movl $0, 0x0C(%esi)
    movb $11, 0x14(%esi)
    movzbl 0x14(%esi), %eax
    movl %eax, 0x90020
    movw $0, 0x10(%esi)
    xorl %eax, %eax
    call .Lvi_cola
    cmpl $'n', %ebp
    jne 94f
    movl $1, %eax
    call .Lvi_cola
94: movb $15, 0x14(%esi)
    cmpl $'n', %ebp
    je .Lvi_red

    # Bloque: escribe el sector 5 y lo vuelve a leer.
    movl $1, 0x40000
    movl $0, 0x40004
    movl $5, 0x40008
    movl $0, 0x4000C
    xorl %ecx, %ecx
12: movl %ecx, %eax
    xorb $0x5A, %al
    movb %al, 0x41000(%ecx)
    incl %ecx
    cmpl $512, %ecx
    jne 12b
    movb $0xFF, 0x42000
    movl $0x40000, 0x30000
    movl $16, 0x30008
    movl $0x00010001, 0x3000C
    movl $0x41000, 0x30010
    movl $512, 0x30018
    movl $0x00020001, 0x3001C
    movl $0x42000, 0x30020
    movl $1, 0x30028
    movl $0x00000002, 0x3002C
    movw $0, 0x30404
    movw $1, 0x30402
    xorl %eax, %eax
    call .Lvi_avisar
    movl $0x90004, %edi
    movl $1, %eax
    call .Lvi_esperar
    movzbl 0x42000, %eax
    movl %eax, 0x90008
    movl $0, 0x40000
    movb $0xFF, 0x42000
    movl $0x43000, 0x30010
    movl $0x00020003, 0x3001C
    movw $0, 0x30406
    movw $2, 0x30402
    xorl %eax, %eax
    call .Lvi_avisar
    movl $0x90004, %edi
    movl $2, %eax
    call .Lvi_esperar
    movzbl 0x42000, %eax
    movl %eax, 0x9000C
    movl $0x41000, %esi
    movl $0x43000, %edi
    movl $512, %ecx
    repe cmpsb
    sete %al
    movzbl %al, %eax
    movl %eax, 0x90010
    movzwl 0x30802, %eax
    movl %eax, 0x90014
    jmp .Lvi_salir

    # Red: ofrece un búfer, manda una trama de difusión y espera la respuesta.
.Lvi_red:
    movl $0x44000, 0x30000
    movl $2048, 0x30008
    movl $2, 0x3000C
    movw $0, 0x30404
    movw $1, 0x30402
    xorl %eax, %eax
    call .Lvi_avisar
    movl $0x45000, %edi
    xorl %eax, %eax
    movl $12, %ecx
    rep stosb
    movb $0xFF, %al
    movl $6, %ecx
    rep stosb
    movl 0x6110, %esi           # la MAC propia, byte a byte
    movl $6, %ecx
13: movb (%esi), %al
    stosb
    incl %esi
    decl %ecx
    jnz 13b
    movb $0x88, %al
    stosb
    movb $0xB5, %al
    stosb
    xorl %eax, %eax
    movl $46, %ecx
14: stosb
    incb %al
    decl %ecx
    jnz 14b
    movl $0x45000, 0x31000
    movl $72, 0x31008
    movl $0, 0x3100C
    movw $0, 0x31404
    movw $1, 0x31402
    movl $1, %eax
    call .Lvi_avisar
    movl $0x90004, %edi
    movl $1, %eax
    call .Lvi_esperar
    movl $0x90018, %edi
    movl $1, %eax
    call .Lvi_esperar
    movl 0x30808, %eax
    movl %eax, 0x90008
    movl $0x4400C, %esi
    movl $0x45012, %edi
    movl $6, %ecx
    repe cmpsb
    sete %al
    movzbl %al, %eax
    movl %eax, 0x9000C
    movl $0x4401A, %esi
    movl $0x4501A, %edi
    movl $46, %ecx
    repe cmpsb
    sete %al
    movzbl %al, %eax
    movl %eax, 0x90010
    movzwl 0x30802, %eax
    movl %eax, 0x90014

.Lvi_salir:
    cli
    movw $0x604, %dx
    movw $0x3400, %ax
    outw %ax, %dx
15: hlt
    jmp 15b

# eax = vector, edx = manejador.
.Lvi_puerta:
    movl %edx, %ecx
    andl $0xFFFF, %ecx
    orl $0x00100000, %ecx
    movl %ecx, 0x70000(,%eax,8)
    andl $0xFFFF0000, %edx
    orl $0x8E00, %edx
    movl %edx, 0x70004(,%eax,8)
    ret
# Configuración PCI: edi = función, eax = registro (ecx = valor al escribir).
.Lvi_leer:
    orl %edi, %eax
    movw $0xCF8, %dx
    outl %eax, %dx
    movw $0xCFC, %dx
    inl %dx, %eax
    ret
.Lvi_poner:
    orl %edi, %eax
    movw $0xCF8, %dx
    outl %eax, %dx
    movl %ecx, %eax
    movw $0xCFC, %dx
    outl %eax, %dx
    ret
# eax = número de cola, esi = configuración común.
.Lvi_cola:
    movw %ax, 0x16(%esi)
    movw $8, 0x18(%esi)
    leal 1(%eax), %ecx
    movw %cx, 0x1A(%esi)
    movl %eax, %ecx
    shll $12, %ecx
    addl $0x30000, %ecx
    movl %ecx, 0x20(%esi)
    movl $0, 0x24(%esi)
    addl $0x400, %ecx
    movl %ecx, 0x28(%esi)
    movl $0, 0x2C(%esi)
    addl $0x400, %ecx
    movl %ecx, 0x30(%esi)
    movl $0, 0x34(%esi)
    movw $1, 0x1C(%esi)
    ret
# eax = número de cola.
.Lvi_avisar:
    movl %eax, %ecx
    imull 0x610C, %eax
    addl 0x6108, %eax
    movw %cx, (%eax)
    ret
# edi = contador, eax = meta: duerme hasta que las interrupciones lo alcancen.
.Lvi_esperar:
16: cli
    cmpl %eax, (%edi)
    jae 17f
    sti
    hlt
    jmp 16b
17: sti
    ret
.Lvi_h1:
    incl 0x90004
    movl $0, 0xFEE000B0
    iretl
.Lvi_h2:
    incl 0x90018
    movl $0, 0xFEE000B0
    iretl
.Lvi_inesperada:
    movl $0xBAD0BAD0, 0x901E0
    jmp .Lvi_salir
virtio_invitado_fin:
    .code64
    .popsection
"#,
    options(att_syntax)
);

unsafe extern "C" {
    static virtio_invitado_inicio: u8;
    static virtio_invitado_fin: u8;
}

fn codigo_invitado() -> &'static [u8] {
    // SEGURIDAD: los dos símbolos delimitan, en la misma sección de solo
    // lectura, los bytes que ensambla el bloque de arriba.
    unsafe {
        let inicio = &raw const virtio_invitado_inicio;
        let fin = &raw const virtio_invitado_fin;
        core::slice::from_raw_parts(inicio, fin as usize - inicio as usize)
    }
}

/// Arma la máquina del invitado `letra` con su puente PCI y deja que `agregar`
/// ponga los aparatos; la corre hasta que se apaga.
fn correr_invitado<T>(
    recurso: Recurso,
    letra: &str,
    agregar: impl FnOnce(&maquinas::Maquina, &Puente) -> Result<T, Falla>,
) -> Result<(maquinas::Maquina, Arc<Puente>, T), Falla> {
    let maquina = armar(recurso, pvh(codigo_invitado(), letra), 1)?;
    let puente = Puente::en_maquina(&maquina).map_err(|e| Falla::texto(format!("Puente::en_maquina: {:?}", e)))?;
    let aparatos = agregar(&maquina, &puente)?;
    correr_hasta_el_fin(&maquina)?;
    exigir(palabra(&maquina, 120)? != 0xBAD0_BAD0, || "el invitado recibió una excepción o interrupción inesperada".into())?;
    exigir(palabra(&maquina, 0)? == 1, || "el invitado no encontró el aparato en el bus PCI".into())?;
    Ok((maquina, puente, aparatos))
}

fn palabras(maquina: &maquinas::Maquina, esperadas: &[(u64, &str, u32)], causa: Option<String>) -> Result<(), Falla> {
    let mut mal = Vec::new();
    for &(n, que, esperado) in esperadas {
        let v = palabra(maquina, n)?;
        if v != esperado {
            mal.push(format!("{} = {:#x} y debía ser {:#x}", que, v, esperado));
        }
    }
    exigir(mal.is_empty() && causa.is_none(), || format!("{}; causa del aparato: {:?}", mal.join("; "), causa))
}

fn invitado_bloque(recurso: Recurso) -> R {
    let datos = Arc::new(Mutex::new(vec![0u8; (SECTORES * 512) as usize]));
    let (maquina, _puente, t) = correr_invitado(recurso, "b", |maquina, puente| {
        let disco = Disco { datos: datos.clone(), vaciados: Arc::default(), solo_lectura: false };
        let t = Transporte::nuevo(Bloque::nuevo(Box::new(disco), "invitado"), maquina.memoria(), Transporte::<Bloque>::registro_en_consola());
        t.conectar(puente).map_err(|e| Falla::texto(format!("conectar virtio-blk: {:?}", e)))?;
        Ok(t)
    })?;
    palabras(
        &maquina,
        &[
            (8, "estado tras negociar", 11),
            (1, "interrupciones MSI-X de la cola", 2),
            (2, "estado de la escritura", 0),
            (3, "estado de la lectura", 0),
            (4, "lo leído es lo escrito", 1),
            (5, "índice usado", 2),
        ],
        t.causa(),
    )?;
    let escrito = datos.tomar()[5 * 512..6 * 512].iter().enumerate().all(|(i, &b)| b == (i as u8) ^ 0x5A);
    exigir(escrito, || "el sector 5 del disco no tiene lo que escribió el invitado".into())?;
    Ok(dice("el invitado encontró virtio-blk, escribió y leyó el sector 5", "2 interrupciones MSI-X, disco comprobado"))
}

/// El otro extremo del cable: devuelve cada trama a quien la mandó.
#[derive(Default)]
struct Eco {
    receptor: Mutex<Option<alloc::sync::Weak<dyn Receptor>>>,
    vistas: AtomicU32,
}

impl Enlace for Eco {
    fn enviar(&self, trama: &[u8]) {
        self.vistas.fetch_add(1, Ordering::SeqCst);
        let receptor = self.receptor.tomar().as_ref().and_then(alloc::sync::Weak::upgrade);
        if let (Some(r), true) = (receptor, trama.len() >= 14) {
            let mut vuelta = trama.to_vec();
            vuelta[0..6].copy_from_slice(&trama[6..12]);
            vuelta[6..12].copy_from_slice(&[0x02, 0, 0, 0, 0, 0xEE]);
            r.recibir(&vuelta);
        }
    }
}

fn invitado_red(recurso: Recurso) -> R {
    let eco = Arc::new(Eco::default());
    let (maquina, _puente, t) = correr_invitado(recurso, "n", |maquina, puente| {
        let red = Red::nueva(eco.clone(), [0x02, 0x4E, 0x56, 0, 0, 0x0A], 1500);
        let t = Transporte::nuevo(red, maquina.memoria(), Transporte::<Red>::registro_en_consola());
        t.conectar(puente).map_err(|e| Falla::texto(format!("conectar virtio-net: {:?}", e)))?;
        let receptor: Arc<dyn Receptor> = t.clone();
        *eco.receptor.tomar() = Some(Arc::downgrade(&receptor));
        Ok(t)
    })?;
    palabras(
        &maquina,
        &[
            (8, "estado tras negociar", 11),
            (1, "interrupciones de la cola de recepción", 1),
            (6, "interrupciones de la cola de envío", 1),
            (2, "bytes recibidos", 72),
            (3, "la trama venía a su MAC", 1),
            (4, "carga igual a la enviada", 1),
            (5, "índice usado de recepción", 1),
        ],
        t.causa(),
    )?;
    let vistas = eco.vistas.load(Ordering::SeqCst);
    exigir(vistas == 1, || format!("salieron {} tramas y el invitado mandó una", vistas))?;
    Ok(dice("el invitado mandó una trama y recibió la respuesta", "MSI-X en las dos colas"))
}
