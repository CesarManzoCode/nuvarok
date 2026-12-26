//! RNDIS (MS-RNDIS) para las funciones que no son las de Android: mensajes de
//! control encapsulados y `REMOTE_NDIS_PACKET_MSG` por los bulk.

use biblioteca::tiempo::monotonico;
use red_usb::preludio::*;

const PAQUETE: u32 = 1;
const INICIAR: u32 = 2;
const DETENER: u32 = 3;
const CONSULTAR: u32 = 4;
const FIJAR: u32 = 5;
const INDICAR: u32 = 7;
const SIGUE_VIVO: u32 = 8;
const RESPUESTA: u32 = 0x8000_0000;

const OID_TRAMA_MAXIMA: u32 = 0x0001_0106;
const OID_VELOCIDAD: u32 = 0x0001_0107;
const OID_FILTRO: u32 = 0x0001_010e;
const OID_ESTADO_ENLACE: u32 = 0x0001_0114;
const OID_MAC_PERMANENTE: u32 = 0x0101_0101;
const OID_MULTIDIFUSION: u32 = 0x0101_0103;

const DIRIGIDOS: u32 = 0x01;
const GRUPOS: u32 = 0x02;
const TODOS_LOS_GRUPOS: u32 = 0x04;
const DIFUSION: u32 = 0x08;
const PROMISCUO: u32 = 0x20;

const CONECTADO: u32 = 0x4001_000b;
const DESCONECTADO: u32 = 0x4001_000c;

/// Lo que se acepta en una transferencia.
const MAX_ENTRADA: u32 = 16 * 1024;
const CABECERA: usize = 44;

pub struct Rndis {
    control: u8,
    puntos: Puntos,
    mac: [u8; 6],
    mtu: u16,
    max_salida: usize,
    max_paquetes: usize,
    puestos: usize,
    alineacion: usize,
    id: u32,
    filtro: u32,
    enlace: EstadoEnlace,
    ultimo_vivo: i64,
}

impl Rndis {
    pub fn iniciar(usb: &mut Usb, diario: &mut Diario) -> Result<Rndis, Fallo> {
        let control = crate::control(usb)?.numero;
        if usb.aparato.interfaces().iter().all(|i| i.clase != 0x0a) {
            usb.aparato.tomar_interfaz(control.saturating_add(1)).con("tomar la interfaz de datos RNDIS")?;
        }
        let datos = usb
            .aparato
            .interfaces()
            .iter()
            .find(|i| i.clase == 0x0a)
            .map(|i| i.numero)
            .ok_or_else(|| Fallo::protocolo("falta la interfaz de datos RNDIS"))?;
        let (alterna, puntos) = usb.puntos_de(|i| i.numero == datos)?;
        if alterna.alternativa != 0 {
            usb.aparato.alternar(datos, alterna.alternativa).con("activar la interfaz de datos RNDIS")?;
        }
        let mut r = Rndis {
            control,
            puntos,
            mac: [0; 6],
            mtu: 1500,
            max_salida: 1600,
            max_paquetes: 1,
            puestos: 0,
            alineacion: 1,
            id: 0,
            filtro: DIRIGIDOS | DIFUSION | TODOS_LOS_GRUPOS,
            enlace: EstadoEnlace::default(),
            ultimo_vivo: monotonico(),
        };
        r.arrancar(usb)?;
        let mac = r.consultar(usb, OID_MAC_PERMANENTE).ok().and_then(|d| seis(&d, 0));
        r.mac = mac_o_azar(mac, diario);
        if let Ok(d) = r.consultar(usb, OID_TRAMA_MAXIMA) {
            r.mtu = le32(&d, 0).map_or(1500, |v| v.clamp(576, 9000) as u16);
        }
        diario.anotar(format!("RNDIS en marcha: MTU {}, {} tramas por transferencia de {}", r.mtu, r.max_paquetes, r.max_salida));
        Ok(r)
    }

    fn arrancar(&mut self, usb: &Usb) -> Result<(), Fallo> {
        // Versión 1.0 y lo que se acepta por transferencia.
        let r = self.orden(usb, INICIAR, &[1, 0, MAX_ENTRADA])?;
        self.max_paquetes = le32(&r, 32).map_or(1, |v| v.clamp(1, 64)) as usize;
        self.max_salida = le32(&r, 36).map_or(1600, |v| v.clamp(1600, MAX_ENTRADA)) as usize;
        self.alineacion = 1usize << le32(&r, 40).unwrap_or(0).min(7);
        self.fijar(usb, OID_FILTRO, &self.filtro.to_le_bytes())
    }

    fn mandar(&self, usb: &Usb, m: &[u8]) -> Result<(), Fallo> {
        usb.escribir_clase(0x00, 0, self.control, m)
    }

    fn mensaje(tipo: u32, campos: &[u32], cola: &[u8]) -> Vec<u8> {
        let largo = 8 + 4 * campos.len() + cola.len();
        let mut m = Vec::with_capacity(largo);
        for v in [tipo, largo as u32].iter().chain(campos) {
            m.extend_from_slice(&v.to_le_bytes());
        }
        m.extend_from_slice(cola);
        m
    }

    /// Lo que el aparato tenga listo. Un rechazo quiere decir «nada todavía».
    fn recibir(&self, usb: &Usb) -> Option<Vec<u8>> {
        let mut b = [0u8; 1025];
        let n = usb.leer_clase(0x01, 0, self.control, &mut b).ok()?;
        (n >= 12).then(|| b[..n.min(b.len())].to_vec())
    }

    /// Lo que no es respuesta a una orden: estado del enlace y «sigue vivo».
    fn suelto(&mut self, usb: &Usb, m: &[u8]) {
        match le32(m, 0) {
            Some(INDICAR) => match le32(m, 8) {
                Some(CONECTADO) => self.enlace.arriba = true,
                Some(DESCONECTADO) => self.enlace.arriba = false,
                _ => {}
            },
            Some(SIGUE_VIVO) => {
                let _ = self.mandar(usb, &Self::mensaje(SIGUE_VIVO | RESPUESTA, &[le32(m, 8).unwrap_or(0), 0], &[]));
            }
            _ => {}
        }
    }

    /// Manda una orden y espera su respuesta. El primer campo de `campos` en
    /// las consultas es el identificador, que se pone aquí.
    fn orden_con(&mut self, usb: &Usb, tipo: u32, campos: &[u32], cola: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.id = self.id.wrapping_add(1);
        let mut todos = alloc::vec![self.id];
        todos.extend_from_slice(campos);
        self.mandar(usb, &Self::mensaje(tipo, &todos, cola))?;
        for _ in 0..500 {
            if let Some(m) = self.recibir(usb) {
                if le32(&m, 0) == Some(tipo | RESPUESTA) && le32(&m, 8) == Some(self.id) {
                    return match le32(&m, 12) {
                        Some(0) => Ok(m),
                        e => Err(Fallo::nuevo(Causa::Rechazado, format!("RNDIS {:#x}: estado {:#010x}", tipo, e.unwrap_or(u32::MAX)))),
                    };
                }
                self.suelto(usb, &m);
            }
            espera::pausa_ms(10);
        }
        Err(Fallo::plazo(&format!("la respuesta RNDIS a la orden {:#x}", tipo)))
    }

    fn orden(&mut self, usb: &Usb, tipo: u32, campos: &[u32]) -> Result<Vec<u8>, Fallo> {
        self.orden_con(usb, tipo, campos, &[])
    }

    fn consultar(&mut self, usb: &Usb, oid: u32) -> Result<Vec<u8>, Fallo> {
        let m = self.orden(usb, CONSULTAR, &[oid, 0, 20, 0])?;
        let largo = le32(&m, 16).unwrap_or(0) as usize;
        let inicio = 8usize.saturating_add(le32(&m, 20).unwrap_or(0) as usize);
        m.get(inicio..inicio.saturating_add(largo))
            .map(<[u8]>::to_vec)
            .ok_or_else(|| Fallo::protocolo(format!("la respuesta RNDIS al OID {:#010x} no cabe en su mensaje", oid)))
    }

    fn fijar(&mut self, usb: &Usb, oid: u32, valor: &[u8]) -> Result<(), Fallo> {
        self.orden_con(usb, FIJAR, &[oid, valor.len() as u32, 20, 0], valor).map(drop)
    }
}

impl Chip for Rndis {
    fn nombre(&self) -> String {
        String::from("RNDIS")
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn puntos(&self) -> Puntos {
        self.puntos
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades { mtu_maximo: self.mtu, filtro: true, promiscuo: true, ..Capacidades::default() }
    }

    fn medidas(&self) -> Medidas {
        Medidas { rx: MAX_ENTRADA as usize, rx_en_vuelo: 8, tx: self.max_salida }
    }

    fn armar(&mut self, bufer: &mut Vec<u8>, envio: &Envio<'_>) -> Result<bool, ErrorTx> {
        if bufer.is_empty() {
            self.puestos = 0;
        }
        let largo = (CABECERA + envio.datos.len()).next_multiple_of(self.alineacion);
        if self.puestos > 0 && (self.puestos >= self.max_paquetes || bufer.len() + largo > self.max_salida) {
            return Ok(false);
        }
        let base = bufer.len();
        let campos = [PAQUETE, largo as u32, 36, envio.datos.len() as u32, 0, 0, 0, 0, 0, 0, 0];
        for v in campos {
            bufer.extend_from_slice(&v.to_le_bytes());
        }
        bufer.extend_from_slice(envio.datos);
        bufer.resize(base + largo, 0);
        self.puestos += 1;
        Ok(true)
    }

    /// Un múltiplo del paquete lleva un byte cero que ningún mensaje cuenta.
    fn cerrar(&mut self, bufer: &mut Vec<u8>) -> bool {
        if bufer.len() % self.puntos.paquete == 0 {
            bufer.push(0);
        }
        false
    }

    fn desarmar(&mut self, mut b: &[u8], recibo: &mut Recibo) {
        while b.len() >= CABECERA {
            let largo = le32(b, 4).unwrap_or(0) as usize;
            if le32(b, 0) != Some(PAQUETE) || largo < CABECERA || largo > b.len() {
                recibo.errores += 1;
                return;
            }
            let inicio = 8usize.saturating_add(le32(b, 8).unwrap_or(0) as usize);
            let n = le32(b, 12).unwrap_or(0) as usize;
            match b[..largo].get(inicio..inicio.saturating_add(n)) {
                Some(t) => recibo.simple(t),
                None => recibo.errores += 1,
            }
            b = &b[largo..];
        }
    }

    fn interrupcion(&mut self, usb: &Usb, _datos: &[u8]) -> bool {
        if let Some(m) = self.recibir(usb) {
            self.suelto(usb, &m);
        }
        true
    }

    /// Cada 5 s: «sigue vivo», el estado del enlace y la velocidad.
    fn leer_enlace(&mut self, usb: &Usb) -> Result<EstadoEnlace, Fallo> {
        let ahora = monotonico();
        if ahora.saturating_sub(self.ultimo_vivo) < 5_000_000_000 && self.enlace.velocidad != 0 {
            return Ok(self.enlace);
        }
        self.ultimo_vivo = ahora;
        self.orden(usb, SIGUE_VIVO, &[])?;
        // Quien no contesta el estado se da por conectado.
        let conectado = self.consultar(usb, OID_ESTADO_ENLACE).map_or(true, |d| le32(&d, 0) == Some(0));
        let velocidad = self.consultar(usb, OID_VELOCIDAD).ok().and_then(|d| le32(&d, 0)).map_or(0, |v| v / 10_000);
        self.enlace = EstadoEnlace { arriba: conectado, velocidad, duplex: 2 };
        Ok(self.enlace)
    }

    fn filtrar(&mut self, usb: &Usb, f: &Filtro) -> Result<(), Fallo> {
        let mut bits = DIRIGIDOS | DIFUSION;
        if f.promiscuo || !f.direcciones.is_empty() {
            bits |= PROMISCUO;
        }
        if f.todos_los_grupos {
            bits |= TODOS_LOS_GRUPOS;
        } else if !f.grupos.is_empty() {
            // Si no admite la lista, se reciben todos.
            bits |= match self.fijar(usb, OID_MULTIDIFUSION, &f.grupos.concat()) {
                Ok(()) => GRUPOS,
                Err(_) => TODOS_LOS_GRUPOS,
            };
        }
        self.filtro = bits;
        self.fijar(usb, OID_FILTRO, &bits.to_le_bytes())
    }

    fn fijar_mtu(&mut self, _usb: &Usb, _mtu: u16) -> Result<(), Fallo> {
        Ok(())
    }

    fn despertar(&mut self, usb: &mut Usb) -> Result<(), Fallo> {
        self.puestos = 0;
        self.arrancar(usb)
    }

    fn detener(&mut self, usb: &Usb) {
        let _ = self.mandar(usb, &Self::mensaje(DETENER, &[self.id.wrapping_add(1)], &[]));
    }
}
