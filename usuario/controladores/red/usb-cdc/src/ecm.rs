//! CDC-ECM, y lo que NCM toma de él: la MAC del descriptor funcional Ethernet,
//! los filtros y los avisos de enlace.

use red_usb::preludio::*;

/// Descriptor funcional (`CS_INTERFACE`) y su subtipo Ethernet (ECM 1.2, 5.4).
const DE_CLASE: u8 = 0x24;
const ETHERNET: u8 = 0x0f;
const CLASE_DATOS: u8 = 0x0a;

const FIJAR_MULTIDIFUSION: u8 = 0x40;
const FIJAR_FILTRO: u8 = 0x43;
const PROMISCUO: u16 = 1 << 0;
const TODOS_LOS_GRUPOS: u16 = 1 << 1;
const DIRIGIDOS: u16 = 1 << 2;
const DIFUSION: u16 = 1 << 3;
const GRUPOS: u16 = 1 << 4;

/// Lo que es igual en ECM y NCM.
pub struct Comunes {
    pub control: u8,
    pub datos: u8,
    pub mac: [u8; 6],
    /// Lo más grande de una trama sin CRC (`wMaxSegmentSize`).
    pub segmento: u16,
    pub filtros: u16,
    /// Si admite `SET_ETHERNET_PACKET_FILTER`.
    pub filtra: bool,
    pub enlace: EstadoEnlace,
    bits: u16,
    grupos: Vec<u8>,
}

impl Comunes {
    pub fn leer(usb: &mut Usb, diario: &mut Diario) -> Result<Comunes, Fallo> {
        let control = crate::control(usb)?;
        let d = control
            .descriptores()
            .find(|d| d.len() >= 13 && d[1] == DE_CLASE && d[2] == ETHERNET)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| Fallo::protocolo("falta el descriptor funcional Ethernet de CDC"))?;
        let mac = usb.texto(d[3]).ok().as_deref().and_then(mac_de_texto);
        let mac = mac_o_azar(mac, diario);
        let segmento = le16(&d, 8).unwrap_or(1514).max(1514);
        let filtros = le16(&d, 10).unwrap_or(0) & 0x7fff;
        let datos = usb
            .aparato
            .interfaces()
            .iter()
            .find(|i| i.clase == CLASE_DATOS)
            .map(|i| i.numero)
            .ok_or_else(|| Fallo::protocolo("falta la interfaz de datos CDC"))?;
        Ok(Comunes {
            control: control.numero,
            datos,
            mac,
            segmento,
            filtros,
            filtra: true,
            // Hasta el primer aviso de conexión se da por conectado: hay
            // aparatos que no avisan nunca.
            enlace: EstadoEnlace { arriba: true, velocidad: 0, duplex: 2 },
            bits: DIRIGIDOS | DIFUSION | TODOS_LOS_GRUPOS,
            grupos: Vec::new(),
        })
    }

    /// Pone la alternativa de datos que trae los dos puntos bulk y devuelve
    /// los puntos.
    pub fn activar(&self, usb: &mut Usb) -> Result<Puntos, Fallo> {
        let datos = self.datos;
        let (alterna, puntos) = usb.puntos_de(|i| i.numero == datos)?;
        usb.aparato.alternar(datos, alterna.alternativa).con("activar la interfaz de datos CDC")?;
        Ok(puntos)
    }

    pub fn apagar(&self, usb: &mut Usb) -> Result<(), Fallo> {
        usb.aparato.alternar(self.datos, 0).con("apagar la interfaz de datos CDC")
    }

    pub fn aplicar_filtro(&self, usb: &Usb) -> Result<(), Fallo> {
        if !self.filtra {
            return Ok(());
        }
        if !self.grupos.is_empty() {
            usb.escribir_clase(FIJAR_MULTIDIFUSION, (self.grupos.len() / 6) as u16, self.control, &self.grupos)?;
        }
        usb.escribir_clase(FIJAR_FILTRO, self.bits, self.control, &[])
    }

    pub fn filtrar(&mut self, usb: &Usb, f: &Filtro) -> Result<(), Fallo> {
        if !self.filtra {
            return Err(Fallo::no_soportado("filtrar: el aparato no admite filtro de paquetes"));
        }
        let mut bits = DIRIGIDOS | DIFUSION;
        self.grupos.clear();
        // Otras direcciones propias no caben en el filtro de CDC.
        if f.promiscuo || !f.direcciones.is_empty() {
            bits |= PROMISCUO;
        }
        if f.todos_los_grupos || f.grupos.len() > usize::from(self.filtros) {
            bits |= TODOS_LOS_GRUPOS;
        } else if !f.grupos.is_empty() {
            bits |= GRUPOS;
            self.grupos = f.grupos.concat();
        }
        self.bits = bits;
        self.aplicar_filtro(usb)
    }

    /// Las notificaciones `NETWORK_CONNECTION` y `CONNECTION_SPEED_CHANGE`.
    pub fn aviso(&mut self, datos: &[u8]) -> bool {
        match (datos.first(), datos.get(1)) {
            (Some(0xa1), Some(0x00)) => {
                self.enlace.arriba = le16(datos, 2).is_some_and(|v| v != 0);
                true
            }
            (Some(0xa1), Some(0x2a)) => {
                if let Some(bits) = le32(datos, 8) {
                    self.enlace.velocidad = bits / 1_000_000;
                }
                true
            }
            _ => false,
        }
    }

    pub fn capacidades(&self) -> Capacidades {
        Capacidades {
            mtu_maximo: self.segmento.saturating_sub(14),
            filtro: self.filtra,
            promiscuo: self.filtra,
            ..Capacidades::default()
        }
    }
}

pub struct Ecm {
    c: Comunes,
    puntos: Puntos,
}

impl Ecm {
    pub fn iniciar(usb: &mut Usb, diario: &mut Diario) -> Result<Ecm, Fallo> {
        let c = Comunes::leer(usb, diario)?;
        let puntos = c.activar(usb)?;
        if let Err(f) = c.aplicar_filtro(usb) {
            diario.avisar(format!("el aparato no tomó el filtro: {}", f));
        }
        Ok(Ecm { c, puntos })
    }
}

impl Chip for Ecm {
    fn nombre(&self) -> String {
        String::from("CDC-ECM")
    }

    fn mac(&self) -> [u8; 6] {
        self.c.mac
    }

    fn puntos(&self) -> Puntos {
        self.puntos
    }

    fn capacidades(&self) -> Capacidades {
        self.c.capacidades()
    }

    fn medidas(&self) -> Medidas {
        Medidas { rx: usize::from(self.c.segmento).saturating_add(4).next_multiple_of(1024), rx_en_vuelo: 32, tx: 0 }
    }

    /// Una trama por transferencia, terminada por un paquete corto.
    fn armar(&mut self, bufer: &mut Vec<u8>, envio: &Envio<'_>) -> Result<bool, ErrorTx> {
        if !bufer.is_empty() {
            return Ok(false);
        }
        bufer.extend_from_slice(envio.datos);
        Ok(true)
    }

    fn desarmar(&mut self, datos: &[u8], recibo: &mut Recibo) {
        recibo.simple(datos);
    }

    fn interrupcion(&mut self, _usb: &Usb, datos: &[u8]) -> bool {
        self.c.aviso(datos)
    }

    fn leer_enlace(&mut self, _usb: &Usb) -> Result<EstadoEnlace, Fallo> {
        Ok(self.c.enlace)
    }

    fn filtrar(&mut self, usb: &Usb, f: &Filtro) -> Result<(), Fallo> {
        self.c.filtrar(usb, f)
    }

    fn fijar_mtu(&mut self, _usb: &Usb, _mtu: u16) -> Result<(), Fallo> {
        // ECM no tiene MTU que programar: el tope es el del descriptor.
        Ok(())
    }

    fn despertar(&mut self, usb: &mut Usb) -> Result<(), Fallo> {
        self.puntos = self.c.activar(usb)?;
        self.c.aplicar_filtro(usb)
    }

    fn detener(&mut self, usb: &Usb) {
        let _ = usb.escribir_clase(FIJAR_FILTRO, 0, self.c.control, &[]);
    }
}
