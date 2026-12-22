//! virtio-vsock de flujo: conexiones entre programas del anfitrión y del
//! invitado sin red, con control de flujo por créditos. El anfitrión es la
//! dirección 2.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use super::cola::Cadena;
use super::transporte::{Colas, Modelo, Transporte};
use super::Falla;

pub const CID_ANFITRION: u64 = 2;
pub const LARGO_CABECERA: usize = 44;
pub const TIPO_FLUJO: u16 = 1;

pub const OP_PEDIR: u16 = 1;
pub const OP_ACEPTAR: u16 = 2;
pub const OP_CORTAR: u16 = 3;
pub const OP_CERRAR: u16 = 4;
pub const OP_DATOS: u16 = 5;
pub const OP_CREDITO: u16 = 6;
pub const OP_PEDIR_CREDITO: u16 = 7;

const NO_RECIBE: u32 = 1;
const NO_ENVIA: u32 = 2;

/// Lo que el anfitrión guarda de cada conexión en cada sentido.
pub const CREDITO_PROPIO: u32 = 256 * 1024;
const MAXIMO_CONEXIONES: usize = 256;
const MAXIMO_CONTROL: usize = 1024;
const MAXIMO_PAQUETE: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cabecera {
    pub origen_cid: u64,
    pub destino_cid: u64,
    pub origen_puerto: u32,
    pub destino_puerto: u32,
    pub largo: u32,
    pub tipo: u16,
    pub operacion: u16,
    pub banderas: u32,
    pub reserva: u32,
    pub consumido: u32,
}

impl Cabecera {
    pub fn de(b: &[u8; LARGO_CABECERA]) -> Cabecera {
        let u32_de = |p: usize| u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]]);
        let u64_de = |p: usize| u64::from(u32_de(p)) | u64::from(u32_de(p + 4)) << 32;
        Cabecera {
            origen_cid: u64_de(0),
            destino_cid: u64_de(8),
            origen_puerto: u32_de(16),
            destino_puerto: u32_de(20),
            largo: u32_de(24),
            tipo: u32_de(28) as u16,
            operacion: (u32_de(28) >> 16) as u16,
            banderas: u32_de(32),
            reserva: u32_de(36),
            consumido: u32_de(40),
        }
    }

    pub fn en_bytes(&self) -> [u8; LARGO_CABECERA] {
        let mut b = [0u8; LARGO_CABECERA];
        b[0..8].copy_from_slice(&self.origen_cid.to_le_bytes());
        b[8..16].copy_from_slice(&self.destino_cid.to_le_bytes());
        b[16..20].copy_from_slice(&self.origen_puerto.to_le_bytes());
        b[20..24].copy_from_slice(&self.destino_puerto.to_le_bytes());
        b[24..28].copy_from_slice(&self.largo.to_le_bytes());
        b[28..30].copy_from_slice(&self.tipo.to_le_bytes());
        b[30..32].copy_from_slice(&self.operacion.to_le_bytes());
        b[32..36].copy_from_slice(&self.banderas.to_le_bytes());
        b[36..40].copy_from_slice(&self.reserva.to_le_bytes());
        b[40..44].copy_from_slice(&self.consumido.to_le_bytes());
        b
    }
}

/// Una conexión: (puerto del invitado, puerto del anfitrión).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Conexion {
    pub invitado: u32,
    pub anfitrion: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EstadoConexion {
    Pidiendo,
    Abierta,
    /// El invitado ya no manda más; lo recibido se puede leer.
    SinMasDatos,
    Cerrada,
}

#[derive(Default)]
struct Flujo {
    pidiendo: bool,
    cortada: bool,
    invitado_no_envia: bool,
    invitado_no_recibe: bool,
    entrada: VecDeque<u8>,
    salida: VecDeque<u8>,
    /// Créditos del invitado.
    reserva: u32,
    consumido_alla: u32,
    mandados: u32,
    /// Lo que el anfitrión ya sacó y lo último que avisó.
    consumido: u32,
    avisado: u32,
    cerrando: bool,
}

pub struct Vsock {
    cid: u64,
    escuchados: BTreeSet<u32>,
    flujos: BTreeMap<Conexion, Flujo>,
    control: VecDeque<Cabecera>,
    nuevas: VecDeque<Conexion>,
    puerto_libre: u32,
}

impl Vsock {
    /// `cid` es la dirección del invitado (3 o más).
    pub fn nuevo(cid: u64) -> Vsock {
        Vsock {
            cid: cid.max(3),
            escuchados: BTreeSet::new(),
            flujos: BTreeMap::new(),
            control: VecDeque::new(),
            nuevas: VecDeque::new(),
            puerto_libre: 0x4000_0000,
        }
    }

    pub fn estado(&self, c: Conexion) -> EstadoConexion {
        match self.flujos.get(&c) {
            None => EstadoConexion::Cerrada,
            Some(f) if f.cortada => EstadoConexion::Cerrada,
            Some(f) if f.pidiendo => EstadoConexion::Pidiendo,
            Some(f) if f.invitado_no_envia => EstadoConexion::SinMasDatos,
            Some(_) => EstadoConexion::Abierta,
        }
    }

    fn cabecera(&self, c: Conexion, operacion: u16) -> Cabecera {
        let consumido = self.flujos.get(&c).map_or(0, |f| f.consumido);
        Cabecera {
            origen_cid: CID_ANFITRION,
            destino_cid: self.cid,
            origen_puerto: c.anfitrion,
            destino_puerto: c.invitado,
            tipo: TIPO_FLUJO,
            operacion,
            reserva: CREDITO_PROPIO,
            consumido,
            ..Cabecera::default()
        }
    }

    fn mandar(&mut self, c: Conexion, operacion: u16, banderas: u32) {
        if self.control.len() < MAXIMO_CONTROL {
            let mut h = self.cabecera(c, operacion);
            h.banderas = banderas;
            self.control.push_back(h);
        }
    }

    fn cortar(&mut self, c: Conexion) {
        self.mandar(c, OP_CORTAR, 0);
        if let Some(f) = self.flujos.get_mut(&c) {
            f.cortada = true;
            // Lo ya recibido sigue disponible para leer.
            if f.entrada.is_empty() {
                self.flujos.remove(&c);
            }
        }
    }

    /// Un paquete del invitado.
    fn paquete(&mut self, h: Cabecera, datos: Vec<u8>) {
        let c = Conexion { invitado: h.origen_puerto, anfitrion: h.destino_puerto };
        if h.origen_cid != self.cid || h.destino_cid != CID_ANFITRION || h.tipo != TIPO_FLUJO {
            if h.operacion != OP_CORTAR {
                self.mandar(c, OP_CORTAR, 0);
            }
            return;
        }
        if let Some(f) = self.flujos.get_mut(&c) {
            (f.reserva, f.consumido_alla) = (h.reserva, h.consumido);
        }
        let viva = self.flujos.get(&c).is_some_and(|f| !f.cortada);
        match h.operacion {
            OP_PEDIR => {
                if self.flujos.contains_key(&c) || !self.escuchados.contains(&c.anfitrion) || self.flujos.len() >= MAXIMO_CONEXIONES {
                    self.mandar(c, OP_CORTAR, 0);
                    return;
                }
                self.flujos.insert(c, Flujo { reserva: h.reserva, consumido_alla: h.consumido, ..Flujo::default() });
                self.nuevas.push_back(c);
                self.mandar(c, OP_ACEPTAR, 0);
            }
            OP_ACEPTAR if viva => {
                if let Some(f) = self.flujos.get_mut(&c) {
                    f.pidiendo = false;
                }
            }
            OP_DATOS if viva => {
                let Some(f) = self.flujos.get_mut(&c) else { return };
                // Mandar más de lo que se le dio de crédito rompe el flujo.
                if f.pidiendo || f.invitado_no_envia || f.entrada.len() + datos.len() > CREDITO_PROPIO as usize {
                    self.cortar(c);
                } else {
                    f.entrada.extend(datos);
                }
            }
            OP_CERRAR if viva => {
                let Some(f) = self.flujos.get_mut(&c) else { return };
                f.invitado_no_envia |= h.banderas & NO_ENVIA != 0;
                f.invitado_no_recibe |= h.banderas & NO_RECIBE != 0;
                if f.invitado_no_recibe {
                    f.salida.clear();
                }
                if f.invitado_no_envia && f.invitado_no_recibe {
                    self.cortar(c);
                }
            }
            OP_CREDITO if viva => {}
            OP_PEDIR_CREDITO if viva => self.mandar(c, OP_CREDITO, 0),
            OP_CORTAR => {
                if let Some(f) = self.flujos.get_mut(&c) {
                    f.cortada = true;
                    f.salida.clear();
                    if f.entrada.is_empty() {
                        self.flujos.remove(&c);
                    }
                }
            }
            _ => self.mandar(c, OP_CORTAR, 0),
        }
    }

    /// El próximo paquete para el invitado, con a lo más `lugar` bytes de datos.
    fn siguiente(&mut self, lugar: usize) -> Option<(Cabecera, Vec<u8>)> {
        if let Some(h) = self.control.pop_front() {
            return Some((h, Vec::new()));
        }
        let listo = self.flujos.iter().find_map(|(c, f)| {
            if f.pidiendo || f.cortada {
                return None;
            }
            let libre = f.reserva.saturating_sub(f.mandados.wrapping_sub(f.consumido_alla)) as usize;
            let n = f.salida.len().min(libre).min(lugar).min(MAXIMO_PAQUETE);
            (n > 0 || (f.cerrando && f.salida.is_empty())).then_some((*c, n))
        });
        let (c, n) = listo?;
        if n == 0 {
            // Se vació lo pendiente de una conexión que el anfitrión cerró.
            let mut h = self.cabecera(c, OP_CERRAR);
            h.banderas = NO_RECIBE | NO_ENVIA;
            self.flujos.remove(&c);
            return Some((h, Vec::new()));
        }
        let mut h = self.cabecera(c, OP_DATOS);
        h.largo = n as u32;
        let f = self.flujos.get_mut(&c)?;
        f.mandados = f.mandados.wrapping_add(n as u32);
        f.avisado = f.consumido;
        Some((h, f.salida.drain(..n).collect()))
    }

    fn hay_para_mandar(&self) -> bool {
        !self.control.is_empty()
            || self.flujos.values().any(|f| {
                !f.pidiendo
                    && !f.cortada
                    && ((f.cerrando && f.salida.is_empty())
                        || (!f.salida.is_empty() && f.reserva > f.mandados.wrapping_sub(f.consumido_alla)))
            })
    }

    fn entregar(&mut self, colas: &mut Colas<'_>) -> Result<(), Falla> {
        let memoria = colas.memoria;
        let Some(cola) = colas.cola(0) else { return Ok(()) };
        while self.hay_para_mandar() {
            let Some(cadena) = cola.sacar(memoria)? else {
                if cola.esperar_mas(memoria)? {
                    continue;
                }
                break;
            };
            let lugar = cadena.largo_escritura();
            if lugar <= LARGO_CABECERA as u64 {
                return Err(Falla::nueva(format!("un búfer de recepción de {} bytes", lugar)));
            }
            let Some((h, datos)) = self.siguiente(lugar as usize - LARGO_CABECERA) else {
                cola.devolver(cadena);
                break;
            };
            cadena.escribir(memoria, 0, &h.en_bytes())?;
            cadena.escribir(memoria, LARGO_CABECERA as u64, &datos)?;
            cola.completar(memoria, cadena, (LARGO_CABECERA + datos.len()) as u32)?;
        }
        Ok(())
    }

    fn recibir_paquete(&mut self, m: &dyn crate::interfaz::MemoriaInvitado, c: &Cadena) -> Result<u32, Falla> {
        let mut b = [0u8; LARGO_CABECERA];
        c.leer_exacto(m, 0, &mut b)?;
        let h = Cabecera::de(&b);
        let largo = h.largo as usize;
        if largo > MAXIMO_PAQUETE || largo as u64 > c.largo_lectura() - LARGO_CABECERA as u64 {
            return Err(Falla::nueva(format!("un paquete que dice traer {} bytes", h.largo)));
        }
        let mut datos = vec![0u8; largo];
        c.leer_exacto(m, LARGO_CABECERA as u64, &mut datos)?;
        self.paquete(h, datos);
        Ok(0)
    }
}

impl Transporte<Vsock> {
    fn operar<R>(&self, f: impl FnOnce(&mut Vsock) -> R) -> Option<R> {
        self.intervenir(|v, colas| {
            let r = f(v);
            v.entregar(colas)?;
            Ok(r)
        })
    }

    /// Acepta conexiones del invitado a este puerto del anfitrión.
    pub fn escuchar(&self, puerto: u32) {
        self.operar(|v| v.escuchados.insert(puerto));
    }

    /// La próxima conexión que el invitado abrió.
    pub fn aceptar(&self) -> Option<Conexion> {
        self.operar(|v| v.nuevas.pop_front()).flatten()
    }

    /// Pide una conexión a un puerto del invitado; está abierta cuando
    /// `estado` deja de decir `Pidiendo`.
    pub fn llamar(&self, puerto_invitado: u32) -> Option<Conexion> {
        self.operar(|v| {
            if v.flujos.len() >= MAXIMO_CONEXIONES {
                return None;
            }
            let c = Conexion { invitado: puerto_invitado, anfitrion: v.puerto_libre };
            v.puerto_libre = v.puerto_libre.wrapping_add(1);
            v.flujos.insert(c, Flujo { pidiendo: true, ..Flujo::default() });
            v.mandar(c, OP_PEDIR, 0);
            Some(c)
        })
        .flatten()
    }

    /// Manda datos; devuelve cuántos se aceptaron (menos si el invitado no
    /// consume).
    pub fn enviar(&self, c: Conexion, datos: &[u8]) -> usize {
        self.operar(|v| {
            let Some(f) = v.flujos.get_mut(&c).filter(|f| !f.cortada && !f.cerrando && !f.invitado_no_recibe) else { return 0 };
            let n = datos.len().min((CREDITO_PROPIO as usize).saturating_sub(f.salida.len()));
            f.salida.extend(&datos[..n]);
            n
        })
        .unwrap_or(0)
    }

    /// Lee lo recibido; devuelve cuántos bytes copió.
    pub fn recibir(&self, c: Conexion, destino: &mut [u8]) -> usize {
        self.operar(|v| {
            let Some(f) = v.flujos.get_mut(&c) else { return 0 };
            let n = destino.len().min(f.entrada.len());
            for (d, o) in destino.iter_mut().zip(f.entrada.drain(..n)) {
                *d = o;
            }
            f.consumido = f.consumido.wrapping_add(n as u32);
            if f.cortada {
                if f.entrada.is_empty() {
                    v.flujos.remove(&c);
                }
            } else if f.consumido.wrapping_sub(f.avisado) >= CREDITO_PROPIO / 2 {
                f.avisado = f.consumido;
                v.mandar(c, OP_CREDITO, 0);
            }
            n
        })
        .unwrap_or(0)
    }

    /// Cierra la conexión después de mandar lo pendiente.
    pub fn cerrar(&self, c: Conexion) {
        self.operar(|v| {
            let Some(f) = v.flujos.get_mut(&c) else { return };
            f.entrada.clear();
            if f.cortada {
                v.flujos.remove(&c);
            } else if f.pidiendo {
                v.cortar(c);
            } else {
                f.cerrando = true;
            }
        });
    }
}

impl Modelo for Vsock {
    fn tipo(&self) -> u16 {
        19
    }

    fn nombre(&self) -> &'static str {
        "virtio-vsock"
    }

    fn clase(&self) -> u32 {
        0x07_80_00
    }

    fn caracteristicas(&self) -> u64 {
        0
    }

    fn numero_colas(&self) -> u16 {
        3
    }

    fn configuracion(&self) -> Vec<u8> {
        self.cid.to_le_bytes().to_vec()
    }

    fn reiniciar(&mut self) {
        self.flujos.clear();
        self.control.clear();
        self.nuevas.clear();
    }

    fn atender(&mut self, cola: u16, colas: &mut Colas<'_>) -> Result<(), Falla> {
        match cola {
            0 => self.entregar(colas),
            1 => {
                colas.vaciar_cola(cola, |m, c| self.recibir_paquete(m, c))?;
                self.entregar(colas)
            }
            // La cola de eventos solo sirve para avisar que el transporte se
            // reinició, cosa que aquí pasa junto con el aparato.
            _ => Ok(()),
        }
    }
}
