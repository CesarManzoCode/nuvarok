//! El administrador de conexiones que algunos chips de Intel llevan en su
//! firmware (ICM). Hace los túneles él solo; el sistema se entera de lo
//! conectado, aprueba los aparatos y le pide los caminos entre equipos.
//!
//! Hay dos dialectos: Alpine Ridge ubica los aparatos por enlace y profundidad,
//! y los demás por ruta.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::familias::thunderbolt::{DialectoFirmware, ModoFirmware, OrdenFirmware};
use controlador::{Causa, Fallo, espera};

use crate::control::{Paquete, cabecera, clase, pasados_ms};
use crate::dominio::{Dominio, Tarea};
use crate::operaciones::Resultado;
use crate::registros::Espacio;
use crate::topologia::{Ad, Permiso, profundidad, puerto_en};
use crate::tuneles::dma::Cruce;
use crate::xdominio::{palabras_de, uuid_de};

mod pedido {
    pub const LISTO: u32 = 0x3;
    pub const APROBAR: u32 = 0x4;
    pub const RETAR: u32 = 0x5;
    pub const PONER_LLAVE: u32 = 0x6;
    pub const RUTA: u32 = 0xA;
    pub const APROBAR_EQUIPO: u32 = 0x10;
    pub const CORTAR_EQUIPO: u32 = 0x11;
    pub const OPERACION: u32 = 0x20;
}

mod evento {
    pub const CONECTADO: u8 = 0x3;
    pub const DESCONECTADO: u8 = 0x4;
    pub const EQUIPO_CONECTADO: u8 = 0x6;
    pub const EQUIPO_DESCONECTADO: u8 = 0x7;
    pub const MONITOR: u8 = 0x8;
    pub const NO_DORMIR: u8 = 0xA;
}

const CON_ERROR: u32 = 1 << 8;
const SIN_LLAVE: u32 = 1 << 9;

const APROBADO: u32 = 1 << 8;
const RECHAZADO: u32 = 1 << 9;
const DE_ARRANQUE: u32 = 1 << 10;

/// Niveles de seguridad que fija el firmware del equipo.
const SOLO_CON_LLAVE: u8 = 2;
const PRIMERO_SIN_PCIE: u8 = 3;

const PLAZO_MS: u64 = 5000;
const PLAZO_APROBAR_MS: u64 = 10_000;
/// Un pedido y sus tres repeticiones.
const INTENTOS: u32 = 4;
/// Lo que tiene para volver a anunciar lo conectado al despertar.
const ANUNCIAR_MS: u64 = 500;

pub(crate) struct Icm {
    dialecto: DialectoFirmware,
    seguridad: u8,
    protocolo: u8,
}

/// Un aparato que anuncia.
struct Anuncio {
    uuid: [u8; 16],
    ruta: u64,
    enlace: u8,
    conexion: u8,
    llave: u8,
    aprobado: bool,
    de_arranque: bool,
}

fn padre_de(ruta: u64) -> u64 {
    match profundidad(ruta) {
        0 => 0,
        n => ruta & !(0xFF << (u32::from(n - 1) * 8)),
    }
}

impl Dominio {
    fn icm_dialecto(&self) -> DialectoFirmware {
        self.firmware.as_ref().map_or(DialectoFirmware::Ninguno, |i| i.dialecto)
    }

    fn icm_es_alpine(&self) -> bool {
        self.icm_dialecto() == DialectoFirmware::AlpineRidge
    }

    /// El firmware del chip atiende y puede administrar.
    pub(crate) fn icm_disponible(&mut self) -> bool {
        match self.info.firmware {
            DialectoFirmware::Ninguno => false,
            DialectoFirmware::AlpineRidge | DialectoFirmware::TitanRidge => self.control.nhi().firmware_estado().corriendo,
            DialectoFirmware::IceLake => true,
            DialectoFirmware::TigerLake | DialectoFirmware::MapleRidge => {
                espera::hasta(10_000, || self.control.nhi().firmware_estado().comprobado)
            }
        }
    }

    // --- Pedidos ---

    fn icm_pedir(&mut self, palabras: &[u32], intentos: u32, plazo_ms: u64) -> Result<Vec<u32>, Fallo> {
        let codigo = palabras.first().copied().unwrap_or(0) & 0xFF;
        for _ in 0..intentos {
            self.control.enviar(clase::FIRMWARE_PEDIDO, palabras)?;
            let respuesta = self.control.esperar(plazo_ms, |p| {
                (p.clase == clase::FIRMWARE_RESPUESTA && p.palabra(0) & 0xFF == codigo).then(|| p.palabras.clone())
            });
            if let Some(r) = respuesta {
                return Ok(r);
            }
            if self.control.nhi().ausente() {
                return Err(Fallo::ausente("el NHI durante un pedido a su firmware"));
            }
        }
        Err(Fallo::plazo(&format!("la respuesta del firmware del chip al pedido {:#x}", codigo)))
    }

    /// Como `icm_pedir`, con el rechazo como falla.
    fn icm_ordenar(&mut self, que: &str, palabras: &[u32], plazo_ms: u64) -> Result<Vec<u32>, Fallo> {
        let r = self.icm_pedir(palabras, INTENTOS, plazo_ms).map_err(|f| f.en(que))?;
        let cabeza = r.first().copied().unwrap_or(CON_ERROR);
        if cabeza & CON_ERROR != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el firmware del chip se negó a {} ({:#010x})", que, cabeza)));
        }
        Ok(r)
    }

    // --- Arrancar ---

    pub(crate) fn arrancar_firmware(&mut self) -> Result<(), Fallo> {
        self.icm_revisar_modo()?;
        self.icm_listo()?;
        // El firmware contesta la configuración más lento.
        self.control.plazo_ms = PLAZO_MS;
        let raiz = self.leer_enrutador(0, None)?;
        self.topo.raiz = Some(raiz);
        if let Some(n) = self.info.identificador {
            let x = self.topo.enr_mut(raiz)?;
            x.uuid = [0xFF; 16];
            x.uuid[..8].copy_from_slice(&n.to_le_bytes());
        }
        self.completar_enrutador(raiz)?;
        self.andando = true;
        Ok(())
    }

    fn icm_revisar_modo(&mut self) -> Result<(), Fallo> {
        if !matches!(self.info.firmware, DialectoFirmware::AlpineRidge | DialectoFirmware::TitanRidge | DialectoFirmware::MapleRidge) {
            return Ok(());
        }
        espera::exigir("que el firmware del chip se compruebe", 3_000_000, || self.control.nhi().firmware_estado().comprobado)?;
        match self.control.nhi().firmware_modo()? {
            ModoFirmware::Administrador => {
                // Sin esto solo acepta los aparatos que certificó Intel.
                self.control.nhi().firmware_orden(OrdenFirmware::AdmitirTodos, 0)
            }
            ModoFirmware::Seguro => Err(Fallo::nuevo(
                Causa::FaltaFirmware,
                "el chip Thunderbolt está en modo seguro: su NVM está dañada y hay que volver a escribirla",
            )),
            otro => Err(Fallo::protocolo(format!("el firmware del chip quedó en el modo {:?}", otro))),
        }
    }

    /// Le dice que hay un sistema. Desde aquí anuncia lo conectado.
    fn icm_listo(&mut self) -> Result<(), Fallo> {
        let dialecto = self.info.firmware;
        let (intentos, plazo_ms) = match dialecto {
            DialectoFirmware::AlpineRidge => (INTENTOS, PLAZO_MS),
            DialectoFirmware::TitanRidge | DialectoFirmware::MapleRidge => (10, 250),
            _ => (3, 20_000),
        };
        let r = self.icm_pedir(&[pedido::LISTO], intentos, plazo_ms)?;
        let info = r.get(1).copied().unwrap_or(0) >> 16;
        let (seguridad, protocolo) = match dialecto {
            DialectoFirmware::AlpineRidge => ((info & 0xF) as u8, 0),
            _ => ((info & 0x7) as u8, (info >> 4 & 0x7) as u8),
        };
        self.firmware = Some(Icm { dialecto, seguridad, protocolo });
        if seguridad >= PRIMERO_SIN_PCIE {
            self.permitidos.pcie = false;
        }
        self.anotar(format!("administra el firmware del chip ({:?}): seguridad {}, protocolo {}", dialecto, seguridad, protocolo));
        // Tarda en volver a contestar la configuración.
        let inicio = monotonico();
        let antes = core::mem::replace(&mut self.control.plazo_ms, 100);
        let r = loop {
            match self.control.leer(0, 0, Espacio::Enrutador, 0, &mut [0]) {
                Ok(()) => break Ok(()),
                Err(f) if pasados_ms(inicio) >= 7500 => break Err(f.en("el enrutador no volvió después de avisar al firmware")),
                Err(_) => espera::pausa_ms(50),
            }
        };
        self.control.plazo_ms = antes;
        r
    }

    // --- Lo que anuncia ---

    pub(crate) fn evento_firmware(&mut self, p: &Paquete) {
        if self.firmware.is_none() || self.topo.raiz.is_none() {
            return;
        }
        let codigo = p.palabra(0) as u8;
        let r = match codigo {
            evento::CONECTADO => self.icm_conectado(p),
            evento::DESCONECTADO => {
                self.icm_desconectado(p);
                Ok(())
            }
            evento::EQUIPO_CONECTADO => self.icm_equipo(p),
            evento::EQUIPO_DESCONECTADO => {
                let uuid = uuid_de(p, if self.icm_es_alpine() { 2 } else { 3 });
                let q = self.equipos.iter().find(|(_, x)| x.uuid == Some(uuid)).map(|(q, _)| *q);
                if let Some(q) = q {
                    self.equipo_se_fue(q);
                }
                Ok(())
            }
            evento::MONITOR => {
                self.anotar("el firmware del chip cambió la configuración de los monitores");
                Ok(())
            }
            evento::NO_DORMIR => {
                self.anotar(format!("el firmware del chip pide que no se le quite la energía (motivo {:#x})", p.palabra(1)));
                Ok(())
            }
            _ => {
                self.anotar(format!("aviso {:#x} desconocido del firmware del chip", codigo));
                Ok(())
            }
        };
        self.seguir("al atender un aviso del firmware del chip", r);
    }

    fn icm_anuncio(&mut self, p: &Paquete) -> Result<Option<Anuncio>, Fallo> {
        let uuid = uuid_de(p, 1);
        let alpine = self.icm_es_alpine();
        // Titan Ridge lo manda en varios paquetes; lo demás es solo su nombre.
        if !alpine && p.palabra(0) >> 16 & 0xFF != 0 {
            return Ok(None);
        }
        let v = p.palabra(if alpine { 5 } else { 7 });
        let info = v >> 16;
        if info & RECHAZADO != 0 {
            self.avisar("el firmware del chip rechazó un aparato: hay demasiados en cadena");
            return Ok(None);
        }
        let mut a = Anuncio {
            uuid,
            ruta: 0,
            enlace: (info & 0x7) as u8,
            conexion: 0,
            llave: 0,
            aprobado: info & APROBADO != 0,
            de_arranque: info & DE_ARRANQUE != 0,
        };
        if alpine {
            (a.llave, a.conexion) = (v as u8, (v >> 8) as u8);
            let nivel = (info >> 4 & 0xF) as u8;
            a.ruta = self.icm_ruta(a.enlace, nivel)?;
        } else {
            a.conexion = v as u8;
            a.ruta = p.ruta_en(5);
        }
        Ok(Some(a))
    }

    /// Alpine Ridge no dice la ruta: se le pregunta.
    fn icm_ruta(&mut self, enlace: u8, nivel: u8) -> Result<u64, Fallo> {
        let donde = u32::from(nivel) << 4 | u32::from(enlace);
        let r = self.icm_ordenar("decir la ruta de un aparato", &[pedido::RUTA, donde << 16], PLAZO_MS)?;
        match r[..] {
            [_, _, alta, baja, ..] => Ok(u64::from(alta & 0x003F_FFFF) << 32 | u64::from(baja)),
            _ => Err(Fallo::protocolo("el firmware del chip contestó una ruta incompleta")),
        }
    }

    fn icm_conectado(&mut self, p: &Paquete) -> Result<(), Fallo> {
        if self.tareas.iter().any(|(_, t)| *t == Tarea::BarrerFirmware) {
            // Sigue anunciando: todavía no se sabe quién falta.
            self.en_ms(ANUNCIAR_MS, Tarea::BarrerFirmware);
        }
        let Some(a) = self.icm_anuncio(p)? else { return Ok(()) };
        if a.ruta == 0 {
            return Err(Fallo::protocolo("el firmware del chip anunció un aparato sin ruta"));
        }
        if let Some(e) = self.topo.por_uuid(&a.uuid).filter(|e| self.topo.ruta(*e) != 0) {
            let x = self.topo.enr_mut(e)?;
            if x.ruta == a.ruta && x.permiso.vale() == a.aprobado {
                x.ido = false;
                x.de_arranque = a.de_arranque;
                (x.enlace_firmware, x.conexion_firmware, x.llave_firmware) = (a.enlace, a.conexion, a.llave);
                return Ok(());
            }
            self.icm_quitar(e);
        }
        let bajada = self.icm_despejar(a.ruta)?;
        let e = self.leer_enrutador(a.ruta, Some(bajada.e))?;
        let x = self.topo.enr_mut(e)?;
        x.uuid = a.uuid;
        x.de_arranque = a.de_arranque;
        (x.enlace_firmware, x.conexion_firmware, x.llave_firmware) = (a.enlace, a.conexion, a.llave);
        if a.aprobado {
            x.permiso = Permiso::Dado;
        }
        if let Err(f) = self.completar_enrutador(e) {
            self.topo.quitar(e);
            return Err(f);
        }
        let sube = self.topo.subida(e);
        self.topo.conectar(bajada, sube);
        self.decidir(e);
        Ok(())
    }

    /// Quita lo que hubiera en una ruta y da el puerto del que cuelga.
    fn icm_despejar(&mut self, ruta: u64) -> Result<Ad, Fallo> {
        let padre = self
            .topo
            .por_ruta(padre_de(ruta))
            .ok_or_else(|| Fallo::protocolo(format!("el firmware del chip anunció {:x} y de donde cuelga no hay nada", ruta)))?;
        let x = self.topo.enr(padre)?;
        let a = Ad { e: padre, p: puerto_en(ruta, x.profundidad) };
        if a.p == 0 || a.p > x.ultimo() {
            return Err(Fallo::protocolo(format!("el firmware del chip anunció {:x}, en un adaptador que no existe", ruta)));
        }
        for n in [Some(a), self.topo.pareja(a)].into_iter().flatten() {
            let x = self.topo.ad(n);
            if let Some(r) = x.remoto {
                self.icm_quitar(r.e);
            }
            if let Some(q) = x.equipo {
                self.equipo_se_fue(q);
            }
        }
        Ok(a)
    }

    /// Los túneles ya los deshizo el firmware: solo se olvida.
    fn icm_quitar(&mut self, e: u32) {
        self.marcar_ido(e);
        self.quitar_rama(e);
    }

    fn icm_desconectado(&mut self, p: &Paquete) {
        let e = if self.icm_es_alpine() {
            let info = p.palabra(1) >> 16;
            let (enlace, nivel) = ((info & 0x7) as u8, (info >> 4 & 0xF) as u8);
            self.topo.todos().find(|(_, x)| x.ruta != 0 && x.enlace_firmware == enlace && x.profundidad == nivel).map(|(e, _)| e)
        } else {
            self.topo.por_ruta(p.ruta_en(1)).filter(|e| self.topo.ruta(*e) != 0)
        };
        if let Some(e) = e {
            self.icm_quitar(e);
        }
    }

    fn icm_equipo(&mut self, p: &Paquete) -> Result<(), Fallo> {
        if !self.permitidos.equipos {
            return Ok(());
        }
        let info = p.palabra(1) >> 16;
        let donde = ((info & 0x7) as u8, (info >> 4 & 0xF) as u8);
        let (uuid, propio, ruta) = (uuid_de(p, 2), uuid_de(p, 6), p.ruta_en(10));
        if ruta == 0 {
            return Err(Fallo::protocolo("el firmware del chip anunció otro equipo sin ruta"));
        }
        let mismo = self.equipos.iter().find(|(_, x)| x.uuid == Some(uuid)).map(|(q, x)| (*q, x.ruta));
        if let Some((q, antes)) = mismo {
            if antes == ruta {
                if let Some(x) = self.equipos.get_mut(&q) {
                    x.ido = false;
                    x.por_firmware = Some(donde);
                }
                return Ok(());
            }
            self.equipo_se_fue(q);
        }
        let puerto = self.icm_despejar(ruta)?;
        self.agregar_equipo(puerto, ruta, propio, Some(uuid), Some(donde));
        Ok(())
    }

    /// Lo que no volvió a anunciar al despertar ya no está.
    pub(crate) fn barrer_firmware(&mut self) {
        for e in self.topo.ids() {
            if self.topo.hay(e) && self.topo.ido(e) {
                self.icm_quitar(e);
            }
        }
    }

    // --- Aprobar aparatos ---

    /// Los datos con los que el firmware reconoce a un aparato.
    fn icm_quien(&self, e: u32) -> Result<Vec<u32>, Fallo> {
        let dialecto = self.icm_dialecto();
        if !matches!(dialecto, DialectoFirmware::AlpineRidge | DialectoFirmware::TitanRidge | DialectoFirmware::MapleRidge) {
            return Err(Fallo::no_soportado("aprobar aparatos: el firmware de este chip los acepta o rechaza solo"));
        }
        let x = self.topo.enr(e)?;
        let mut v = Vec::from(palabras_de(x.uuid));
        if dialecto == DialectoFirmware::AlpineRidge {
            v.push(u32::from(x.llave_firmware) | u32::from(x.conexion_firmware) << 8);
        } else {
            v.extend_from_slice(&cabecera(x.ruta));
            v.push(u32::from(x.conexion_firmware));
        }
        Ok(v)
    }

    fn icm_pedido_de(&self, codigo: u32, e: u32, mas: &[u8]) -> Result<Vec<u32>, Fallo> {
        let mut v = alloc::vec![codigo];
        v.extend_from_slice(&self.icm_quien(e)?);
        v.extend(mas.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])));
        Ok(v)
    }

    pub(crate) fn icm_aprobar(&mut self, e: u32) -> Result<(), Fallo> {
        let p = self.icm_pedido_de(pedido::APROBAR, e, &[])?;
        self.icm_ordenar("aprobar el aparato", &p, PLAZO_APROBAR_MS).map(|_| ())
    }

    /// Comprueba llaves: solo si el nivel de seguridad es ese.
    pub(crate) fn icm_con_llaves(&self) -> bool {
        self.firmware.as_ref().is_some_and(|i| {
            i.seguridad == SOLO_CON_LLAVE
                && matches!(i.dialecto, DialectoFirmware::AlpineRidge | DialectoFirmware::TitanRidge | DialectoFirmware::MapleRidge)
        })
    }

    /// Graba una llave en el aparato, que queda aprobado.
    pub(crate) fn icm_poner_llave(&mut self, e: u32, llave: &[u8; 32]) -> Result<(), Fallo> {
        if !self.icm_con_llaves() {
            return Err(Fallo::no_soportado(
                "grabar llaves: hace falta el administrador de firmware del chip con el nivel de seguridad de llaves",
            ));
        }
        let mut p = self.icm_pedido_de(pedido::PONER_LLAVE, e, llave)?;
        let r = self.icm_ordenar("grabar la llave del aparato", &p, PLAZO_MS);
        p.fill(0);
        r?;
        self.icm_aprobar(e)
    }

    /// Lo que contesta un aparato a un reto; el firmware lo aprueba después.
    pub(crate) fn icm_retar(&mut self, e: u32, reto: &[u8; 32]) -> Result<[u8; 32], Fallo> {
        let p = self.icm_pedido_de(pedido::RETAR, e, reto)?;
        let r = self.icm_pedir(&p, INTENTOS, PLAZO_MS)?;
        let cabeza = r.first().copied().unwrap_or(CON_ERROR);
        if cabeza & SIN_LLAVE != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, "el aparato no tiene ninguna llave"));
        }
        if cabeza & CON_ERROR != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el firmware del chip no pudo retar al aparato ({:#010x})", cabeza)));
        }
        // La respuesta va después de repetir todo el pedido.
        let palabras = r.get(p.len()..p.len() + 8).ok_or_else(|| Fallo::protocolo("la respuesta al reto llegó incompleta"))?;
        let mut dice = [0; 32];
        for (d, v) in dice.chunks_exact_mut(4).zip(palabras) {
            d.copy_from_slice(&v.to_le_bytes());
        }
        Ok(dice)
    }

    // --- Caminos entre equipos ---

    pub(crate) fn icm_aprobar_equipo(&mut self, q: u32, c: Cruce) -> Result<(), Fallo> {
        let mut p = self.icm_equipo_de(pedido::APROBAR_EQUIPO, q)?;
        p.push(u32::from(c.salto_envio) | u32::from(c.anillo_envio) << 16);
        p.push(u32::from(c.salto_recepcion) | u32::from(c.anillo_recepcion) << 16);
        self.icm_ordenar("abrir el paso a otro equipo", &p, PLAZO_MS).map(|_| ())
    }

    fn icm_equipo_de(&self, codigo: u32, q: u32) -> Result<Vec<u32>, Fallo> {
        let x = self.equipos.get(&q).ok_or_else(|| Fallo::ausente("el otro equipo"))?;
        let uuid = x.uuid.ok_or_else(|| Fallo::protocolo("no se sabe quién es el otro equipo"))?;
        let mut p = alloc::vec![codigo];
        if self.icm_es_alpine() {
            let (enlace, nivel) = x.por_firmware.unwrap_or((0, 0));
            p.push((u32::from(nivel) << 4 | u32::from(enlace)) << 16);
        } else {
            p.extend_from_slice(&cabecera(x.ruta));
        }
        p.extend_from_slice(&palabras_de(uuid));
        Ok(p)
    }

    pub(crate) fn icm_cortar_equipo(&mut self, q: u32, _cruce: Cruce) -> Result<(), Fallo> {
        if self.icm_es_alpine() {
            let enlace = self.equipos.get(&q).and_then(|x| x.por_firmware).map_or(1, |(n, _)| n);
            let puerto = enlace.saturating_sub(1) / 2;
            for etapa in [1, 2] {
                self.control.nhi().firmware_orden(OrdenFirmware::CortarPuerto(puerto), etapa)?;
                espera::pausa_us(10);
            }
            return Ok(());
        }
        let mut p = self.icm_equipo_de(pedido::CORTAR_EQUIPO, q)?;
        p.insert(1, 0);
        for etapa in [1, 2] {
            p[1] = etapa;
            self.icm_ordenar("cortar el paso a otro equipo", &p, PLAZO_MS)?;
            espera::pausa_us(10);
        }
        Ok(())
    }

    // --- Operaciones de enrutador ---

    /// Pide la operación por el firmware, que si no la haría a la vez que él.
    /// `NoSoportado` si su protocolo es de antes: entonces se hace directo.
    pub(crate) fn icm_operacion(&mut self, e: u32, codigo: u16, metadato: Option<u32>, recibir: usize) -> Result<Resultado, Fallo> {
        if self.firmware.as_ref().is_none_or(|i| i.protocolo < 3) {
            return Err(Fallo::no_soportado("operaciones por el firmware del chip"));
        }
        let [alta, baja] = cabecera(self.topo.enr(e)?.ruta);
        let mut p = alloc::vec![pedido::OPERACION, alta, baja, metadato.unwrap_or(0), u32::from(codigo)];
        p.resize(5 + 16, 0);
        let r = self.icm_ordenar(&format!("la operación {:#x} del enrutador", codigo), &p, PLAZO_MS)?;
        let datos = r.get(5..5 + recibir).ok_or_else(|| Fallo::protocolo("la operación por firmware devolvió menos datos"))?;
        Ok(Resultado { estado: (r[4] >> 16) as u8, metadato: r[3], datos: datos.to_vec() })
    }

    // --- Dormir, despertar y terminar ---

    pub(crate) fn suspender_firmware(&mut self, notas: &mut Vec<String>) {
        let mut ordenes = Vec::new();
        if self.icm_es_alpine() {
            ordenes.push(OrdenFirmware::GuardarAparatos);
        }
        ordenes.push(OrdenFirmware::ControladorSeVa);
        for o in ordenes {
            if let Err(f) = self.control.nhi().firmware_orden(o, 0) {
                notas.push(format!("el firmware del chip Thunderbolt no tomó una orden antes de dormir: {}", f));
            }
        }
    }

    pub(crate) fn reanudar_firmware(&mut self) -> Result<(), Fallo> {
        let raiz = self.topo.raiz.ok_or_else(|| Fallo::ausente("el enrutador del equipo"))?;
        // Lo que siga conectado lo vuelve a anunciar.
        for h in self.topo.hijos(raiz) {
            self.marcar_ido(h);
        }
        for x in self.equipos.values_mut() {
            x.ido = true;
        }
        self.icm_listo()?;
        self.andando = true;
        self.en_ms(ANUNCIAR_MS, Tarea::BarrerFirmware);
        Ok(())
    }

    pub(crate) fn detener_firmware(&mut self) {
        if self.firmware.is_some() {
            if let Err(f) = self.control.nhi().firmware_orden(OrdenFirmware::ControladorSeVa, 0) {
                self.anotar(format!("el firmware del chip no tomó la despedida: {}", f));
            }
        }
    }
}
