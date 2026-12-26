//! La tarjeta de red virtio (virtio 1.3, 5.1), sobre cualquier transporte.
//!
//! Lo que se programa en el aparato se pierde al reiniciarlo: al suspender se
//! reinicia y al despertar se arma entero de nuevo.

#![no_std]
#![no_main]

extern crate alloc;

mod colas;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use comun_virtio::{Cola, config8, config16, config32, f, negociar};
use controlador::buses::virtio::AparatoVirtio;
use controlador::familias::Comun;
use controlador::familias::red::{
    Capacidades, Contadores, ControladorRed, Envio, ErrorTx, EstadoEnlace, Filtro, Novedades, Reanudacion, Red, Suma, Trama,
};
use controlador::modulo::Diario;
use controlador::pci::Dma;
use controlador::{Avisos, Causa, Con, Contexto, Fallo, Regla};
use nv::interfaz::Paquete;

use colas::{BUFER, Envios, NoCabe, Ordenes, Parcial, Recepcion};

const VIRTIO_RED: u32 = 1;

controlador::modulo! {
    nombre: "ctl-red-virtio-net",
    familia: Red,
    reglas: &[Regla::virtio(VIRTIO_RED)],
    firmware: &[],
    iniciar: iniciar,
}

const F_CSUM: u64 = 1 << 0;
const F_GUEST_CSUM: u64 = 1 << 1;
const F_MTU: u64 = 1 << 3;
const F_MAC: u64 = 1 << 5;
const F_HOST_TSO4: u64 = 1 << 11;
const F_HOST_TSO6: u64 = 1 << 12;
const F_HOST_ECN: u64 = 1 << 13;
const F_MRG_RXBUF: u64 = 1 << 15;
const F_STATUS: u64 = 1 << 16;
const F_CTRL_VQ: u64 = 1 << 17;
const F_CTRL_RX: u64 = 1 << 18;
const F_ANNOUNCE: u64 = 1 << 21;
const F_MQ: u64 = 1 << 22;
const F_CTRL_MAC: u64 = 1 << 23;
const F_ANY_LAYOUT: u64 = 1 << 27;
const F_SPEED_DUPLEX: u64 = 1 << 63;

/// Configuración propia (5.1.4).
const CFG_MAC: usize = 0;
const CFG_ESTADO: usize = 6;
const CFG_PARES: usize = 8;
const CFG_MTU: usize = 10;
const CFG_VELOCIDAD: usize = 12;
const CFG_DUPLEX: usize = 16;
const S_ENLACE: u16 = 1;
const S_ANUNCIAR: u16 = 2;

/// `virtio_net_hdr` (5.1.6).
const H_NECESITA_SUMA: u8 = 1;
const H_SUMA_VALIDA: u8 = 2;
const GSO_TCPV4: u8 = 1;
const GSO_TCPV6: u8 = 4;
const GSO_ECN: u8 = 0x80;

/// Clases de órdenes (5.1.6.5).
const ORDEN_RX: u8 = 0;
const RX_PROMISCUO: u8 = 0;
const RX_TODOS_LOS_GRUPOS: u8 = 1;
const ORDEN_MAC: u8 = 1;
const MAC_TABLA: u8 = 0;
const MAC_DIRECCION: u8 = 1;
const ORDEN_ANUNCIO: u8 = 3;
const ORDEN_MQ: u8 = 4;

const MAX_PARES: u16 = 4;
const MAX_DIRECCIONES: usize = 64;
const PRESUPUESTO: usize = 256;
const TRAMA_MAXIMA: usize = 65_550;
const AVISO_CONFIG: u32 = 1;
const AVISO_RX: u32 = 2;
const AVISO_TX: u32 = 10;
const AVISO_ORDENES: u32 = 31;

/// Lo que vive mientras el aparato está en marcha; se arma entero en `arrancar`.
struct Marcha {
    rasgos: u64,
    /// Cabecera de 12 bytes (moderno o con búferes combinados) o de 10.
    cabecera: usize,
    recepciones: Vec<Recepcion>,
    envios: Vec<Envios>,
    ordenes: Option<Ordenes>,
}

impl Marcha {
    fn tiene(&self, rasgo: u64) -> bool {
        self.rasgos & rasgo != 0
    }

    fn rota(&self) -> bool {
        self.recepciones.iter().any(|r| r.cola.rota()) || self.envios.iter().any(|e| e.cola.rota())
    }
}

struct Cuenta {
    rx_tramas: u64,
    rx_bytes: u64,
    rx_errores: u64,
    tx_tramas: u64,
    tx_bytes: u64,
    tx_errores: u64,
    interrupciones: u64,
    sumas_completadas: u64,
    anuncios: u64,
    reinicios: u64,
}

struct Modulo {
    aparato: Box<dyn AparatoVirtio>,
    dma: Dma,
    avisos: Avisos,
    marcha: Option<Marcha>,
    mac: [u8; 6],
    mac_cambiada: bool,
    mtu: u16,
    mtu_maximo: u16,
    pares: u16,
    filtro: Option<Filtro>,
    enlace: EstadoEnlace,
    ausente: bool,
    cuenta: Cuenta,
    diario: Diario,
}

fn completar_suma(trama: &mut [u8], desde: usize, lugar: usize) -> bool {
    let Some(fin) = lugar.checked_add(2) else { return false };
    if desde >= trama.len() || fin > trama.len() || lugar < desde {
        return false;
    }
    let mut suma: u32 = 0;
    for par in trama[desde..].chunks(2) {
        let palabra = u16::from_be_bytes([par[0], par.get(1).copied().unwrap_or(0)]);
        suma = suma.wrapping_add(u32::from(palabra));
        suma = (suma & 0xFFFF) + (suma >> 16);
    }
    let mut valor = !(suma as u16);
    // En UDP, 0 quiere decir «sin suma».
    if valor == 0 {
        valor = 0xFFFF;
    }
    trama[lugar..fin].copy_from_slice(&valor.to_be_bytes());
    true
}

/// La suma pedida y la partición, en la cabecera virtio.
fn cabecera_de_envio(marcha: &Marcha, envio: &Envio<'_>) -> Result<[u8; 12], ErrorTx> {
    let mut h = [0u8; 12];
    let Some(s) = envio.suma else {
        return if envio.segmentar.is_some() { Err(ErrorTx::NoSoportado) } else { Ok(h) };
    };
    let (desde, lugar) = (usize::from(s.desde), usize::from(s.lugar));
    if !marcha.tiene(F_CSUM) || desde < 14 || lugar < desde || lugar + 2 > envio.datos.len() {
        return Err(ErrorTx::NoSoportado);
    }
    h[0] = H_NECESITA_SUMA;
    h[6..8].copy_from_slice(&s.desde.to_le_bytes());
    h[8..10].copy_from_slice(&(s.lugar - s.desde).to_le_bytes());
    if let Some(mss) = envio.segmentar {
        let pedido = if s.ipv6 { F_HOST_TSO6 } else { F_HOST_TSO4 };
        if !marcha.tiene(pedido) || s.protocolo != 6 || mss == 0 {
            return Err(ErrorTx::NoSoportado);
        }
        // El largo de la cabecera TCP está en los 4 bits altos de su byte 12.
        let largo_tcp = envio.datos.get(desde + 12).map(|b| usize::from(b >> 4) * 4).ok_or(ErrorTx::NoSoportado)?;
        let cwr = envio.datos.get(desde + 13).is_some_and(|b| b & 0x80 != 0);
        let cabeceras = u16::try_from(desde + largo_tcp).map_err(|_| ErrorTx::NoSoportado)?;
        h[1] = if s.ipv6 { GSO_TCPV6 } else { GSO_TCPV4 };
        if cwr {
            if !marcha.tiene(F_HOST_ECN) {
                return Err(ErrorTx::NoSoportado);
            }
            h[1] |= GSO_ECN;
        }
        h[2..4].copy_from_slice(&cabeceras.to_le_bytes());
        h[4..6].copy_from_slice(&mss.to_le_bytes());
    }
    Ok(h)
}

/// RARP inverso (RFC 903) a todos: los conmutadores vuelven a aprender dónde está
/// esta MAC tras una migración.
fn anuncio(mac: [u8; 6]) -> [u8; 60] {
    let mut t = [0u8; 60];
    t[0..6].fill(0xFF);
    t[6..12].copy_from_slice(&mac);
    t[12..22].copy_from_slice(&[0x80, 0x35, 0x00, 0x01, 0x08, 0x00, 6, 4, 0x00, 0x03]);
    t[22..28].copy_from_slice(&mac);
    t[32..38].copy_from_slice(&mac);
    t
}

impl Modulo {
    fn arrancar(&mut self) -> Result<(), Fallo> {
        // Primero se detiene el aparato: después se puede soltar su memoria.
        let aparato = &*self.aparato;
        aparato.reiniciar()?;
        self.marcha = None;
        let ofrece = aparato.ofrece();
        let mut deseadas = F_CSUM | F_GUEST_CSUM | F_MTU | F_MAC | F_STATUS | F_SPEED_DUPLEX | F_ANY_LAYOUT;
        if ofrece & F_CSUM != 0 {
            deseadas |= F_HOST_TSO4 | F_HOST_TSO6 | F_HOST_ECN;
        }
        if ofrece & F_CTRL_VQ != 0 {
            deseadas |= F_CTRL_VQ | F_CTRL_RX | F_ANNOUNCE | F_MQ | F_CTRL_MAC;
        }
        // Sin poder mezclar cabecera y datos no se combinan búferes.
        if ofrece & (f::VERSION_1 | F_ANY_LAYOUT) != 0 {
            deseadas |= F_MRG_RXBUF;
        }
        let rasgos = negociar(aparato, deseadas, 0)?;
        let combina = rasgos & F_MRG_RXBUF != 0;
        let cabecera = if rasgos & (f::VERSION_1 | F_MRG_RXBUF) != 0 { 12 } else { 10 };
        self.mtu_maximo = if rasgos & F_MTU != 0 { config16(aparato, CFG_MTU)?.clamp(68, 65_500) } else { 1500 };
        self.mtu = self.mtu.clamp(68, self.mtu_maximo);
        let pares_del_aparato =
            if rasgos & F_MQ != 0 { config16(aparato, CFG_PARES)?.clamp(1, 0x8000) } else { 1 };
        self.pares = pares_del_aparato.min(MAX_PARES);
        let cola_de_ordenes = pares_del_aparato.saturating_mul(2);
        // Sin combinar búferes, cada uno tiene que alojar la trama más larga.
        let tam = if combina { BUFER } else { (usize::from(self.mtu_maximo) + 18 + cabecera).next_multiple_of(BUFER) };
        let aparte = if rasgos & (f::VERSION_1 | F_ANY_LAYOUT) != 0 { 0 } else { cabecera };
        let con_grandes = rasgos & (F_HOST_TSO4 | F_HOST_TSO6) != 0 || usize::from(self.mtu_maximo) + 18 + cabecera > BUFER;

        let mut recepciones = Vec::new();
        let mut envios = Vec::new();
        for par in 0..self.pares {
            let rx = Cola::crear(aparato, &self.dma, par * 2, rasgos, 256)?;
            rx.activar(aparato, &self.avisos, AVISO_RX + u32::from(par))?;
            let tx = Cola::crear(aparato, &self.dma, par * 2 + 1, rasgos, 256)?;
            tx.activar(aparato, &self.avisos, AVISO_TX + u32::from(par))?;
            recepciones.push((rx, par));
            envios.push(Envios::nuevo(tx, &self.dma, con_grandes)?);
        }
        let ordenes = if rasgos & F_CTRL_VQ != 0 {
            let cola = Cola::crear(aparato, &self.dma, cola_de_ordenes, rasgos, 16)?;
            cola.activar(aparato, &self.avisos, AVISO_ORDENES)?;
            Some(Ordenes::nuevas(cola, &self.dma)?)
        } else {
            None
        };
        if let Err(f) = aparato.avisar_config(&self.avisos, AVISO_CONFIG) {
            self.diario.avisar(format!("los cambios de enlace solo se verán cada segundo: {}", f));
        }
        aparato.listo()?;
        // Los búferes se ponen con el aparato ya en marcha.
        let mut listas = Vec::new();
        for (cola, par) in recepciones {
            let mut r = Recepcion::nueva(cola, &self.dma, tam, aparte)?;
            r.cola.avisar_si_hace_falta(aparato);
            // Los avisos se piden después de poner los búferes: `nueva` los calla.
            if r.cola.pedir_avisos() {
                self.avisos.avisar(AVISO_RX + u32::from(par), [0; 4])?;
            }
            listas.push(r);
        }
        let mut marcha = Marcha { rasgos, cabecera, recepciones: listas, envios, ordenes };
        if let Some(o) = &mut marcha.ordenes {
            if self.pares > 1 {
                o.mandar(aparato, ORDEN_MQ, 0, &[&self.pares.to_le_bytes()]).con("activar varias colas")?;
            }
            // Lo mínimo: propia, difusión y toda la multidifusión.
            if rasgos & F_CTRL_RX != 0 {
                o.mandar(aparato, ORDEN_RX, RX_PROMISCUO, &[&[0]])?;
                o.mandar(aparato, ORDEN_RX, RX_TODOS_LOS_GRUPOS, &[&[1]])?;
            }
        }
        self.diario.anotar(format!(
            "en marcha: características {:#x}, {} par(es) de colas, MTU máximo {}, búferes de {} bytes",
            rasgos, self.pares, self.mtu_maximo, tam
        ));
        self.marcha = Some(marcha);
        if self.mac_cambiada {
            self.poner_mac(self.mac)?;
        }
        if let Some(filtro) = self.filtro.clone() {
            self.poner_filtro(&filtro)?;
        }
        Ok(())
    }

    fn poner_mac(&mut self, mac: [u8; 6]) -> Result<(), Fallo> {
        let aparato = &*self.aparato;
        let m = self.marcha.as_mut().ok_or_else(|| Fallo::nuevo(Causa::Suspendido, "la red virtio está quieta"))?;
        let antiguo = m.rasgos & f::VERSION_1 == 0;
        match &mut m.ordenes {
            Some(o) if m.rasgos & F_CTRL_MAC != 0 => o.mandar(aparato, ORDEN_MAC, MAC_DIRECCION, &[&mac]),
            _ if antiguo => aparato.escribir_config(CFG_MAC, &mac),
            _ => Err(Fallo::no_soportado("cambiar la dirección MAC de esta red virtio")),
        }
    }

    fn poner_filtro(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        let aparato = &*self.aparato;
        let m = self.marcha.as_mut().ok_or_else(|| Fallo::nuevo(Causa::Suspendido, "la red virtio está quieta"))?;
        let rasgos = m.rasgos;
        let Some(o) = m.ordenes.as_mut().filter(|_| rasgos & F_CTRL_RX != 0) else {
            return Err(Fallo::no_soportado("filtrar en esta red virtio"));
        };
        let caben = filtro.grupos.len() <= MAX_DIRECCIONES && filtro.direcciones.len() <= MAX_DIRECCIONES;
        // Las direcciones que no caben en la tabla se reciben promiscuamente.
        let promiscuo = filtro.promiscuo || filtro.direcciones.len() > MAX_DIRECCIONES;
        o.mandar(aparato, ORDEN_RX, RX_PROMISCUO, &[&[u8::from(promiscuo)]])?;
        let todos = filtro.todos_los_grupos || !caben || rasgos & F_CTRL_MAC == 0;
        o.mandar(aparato, ORDEN_RX, RX_TODOS_LOS_GRUPOS, &[&[u8::from(todos)]])?;
        if rasgos & F_CTRL_MAC != 0 {
            let tabla = |lista: &[[u8; 6]]| {
                let lista = if lista.len() > MAX_DIRECCIONES { &[][..] } else { lista };
                let mut t = Vec::from((lista.len() as u32).to_le_bytes());
                lista.iter().for_each(|d| t.extend_from_slice(d));
                t
            };
            o.mandar(aparato, ORDEN_MAC, MAC_TABLA, &[&tabla(&filtro.direcciones), &tabla(&filtro.grupos)])?;
        }
        Ok(())
    }

    fn entregar(&mut self, cabecera: [u8; 12], mut datos: Vec<u8>, cola: u16, con_suma: bool, tramas: &mut Vec<Trama>) {
        if datos.len() < 14 {
            self.cuenta.rx_errores = self.cuenta.rx_errores.saturating_add(1);
            return;
        }
        let banderas = cabecera[0];
        // Con `GUEST_CSUM`, un paquete de otra máquina del mismo anfitrión puede
        // venir con la suma a medias: se completa.
        if con_suma && banderas & H_NECESITA_SUMA != 0 {
            let desde = usize::from(u16::from_le_bytes([cabecera[6], cabecera[7]]));
            let lugar = desde.saturating_add(usize::from(u16::from_le_bytes([cabecera[8], cabecera[9]])));
            if !completar_suma(&mut datos, desde, lugar) {
                self.cuenta.rx_errores = self.cuenta.rx_errores.saturating_add(1);
                return;
            }
            self.cuenta.sumas_completadas = self.cuenta.sumas_completadas.saturating_add(1);
        }
        let bien = con_suma && banderas & (H_NECESITA_SUMA | H_SUMA_VALIDA) != 0;
        self.cuenta.rx_tramas = self.cuenta.rx_tramas.saturating_add(1);
        self.cuenta.rx_bytes = self.cuenta.rx_bytes.saturating_add(datos.len() as u64);
        tramas.push(Trama { datos, suma: if bien { Suma::Bien } else { Suma::SinComprobar }, vlan: None, cola });
    }

    /// Recoge de una cola hasta llenar el presupuesto. `true` si quedó algo.
    fn recibir(&mut self, m: &mut Marcha, par: usize, tramas: &mut Vec<Trama>) -> bool {
        let (cabecera, combina, con_suma) = (m.cabecera, m.tiene(F_MRG_RXBUF), m.tiene(F_GUEST_CSUM));
        let Some(rx) = m.recepciones.get_mut(par) else { return false };
        let mut quedan = false;
        loop {
            if tramas.len() >= PRESUPUESTO {
                quedan = true;
                break;
            }
            let Some(u) = rx.cola.usado() else {
                if rx.cola.pedir_avisos() {
                    continue;
                }
                break;
            };
            let leido = rx.leer(u.ficha, u.largo);
            if let Err(f) = rx.poner(u.ficha) {
                self.diario.avisar(format!("no se pudo devolver un búfer de recepción: {}", f));
            }
            let Some(mut bytes) = leido else {
                self.cuenta.rx_errores = self.cuenta.rx_errores.saturating_add(1);
                continue;
            };
            if let Some(mut p) = rx.parcial.take() {
                p.datos.append(&mut bytes);
                p.faltan -= 1;
                if p.datos.len() > TRAMA_MAXIMA {
                    self.cuenta.rx_errores = self.cuenta.rx_errores.saturating_add(1);
                } else if p.faltan > 0 {
                    rx.parcial = Some(p);
                } else {
                    self.entregar(p.cabecera, p.datos, par as u16, con_suma, tramas);
                }
                continue;
            }
            if bytes.len() < cabecera {
                self.cuenta.rx_errores = self.cuenta.rx_errores.saturating_add(1);
                continue;
            }
            let mut h = [0u8; 12];
            h[..cabecera].copy_from_slice(&bytes[..cabecera]);
            let bufer_s = if combina { u16::from_le_bytes([h[10], h[11]]) } else { 1 };
            bytes.drain(..cabecera);
            if bufer_s == 1 {
                self.entregar(h, bytes, par as u16, con_suma, tramas);
            } else if bufer_s == 0 || bufer_s > rx.cola.tamano() {
                self.cuenta.rx_errores = self.cuenta.rx_errores.saturating_add(1);
            } else {
                rx.parcial = Some(Parcial { cabecera: h, datos: bytes, faltan: bufer_s - 1 });
            }
        }
        rx.cola.avisar_si_hace_falta(&*self.aparato);
        quedan
    }

    /// Lee el estado del enlace y atiende el pedido de anuncio. `Some` si cambió.
    fn mirar_enlace(&mut self) -> Option<EstadoEnlace> {
        let m = self.marcha.as_mut()?;
        let aparato = &*self.aparato;
        let mut estado = EstadoEnlace { arriba: true, velocidad: 0, duplex: 0 };
        if m.rasgos & F_STATUS != 0 {
            let s = match config16(aparato, CFG_ESTADO) {
                Ok(s) => s,
                Err(f) => {
                    if f.causa == Causa::Ausente {
                        self.ausente = true;
                    }
                    return None;
                }
            };
            estado.arriba = s & S_ENLACE != 0;
            if s & S_ANUNCIAR != 0 && m.rasgos & F_ANNOUNCE != 0 {
                let vacia = [0u8; 12];
                if let Some(e) = m.envios.first_mut()
                    && e.mandar(&vacia[..m.cabecera], &anuncio(self.mac)).is_ok()
                {
                    e.cola.avisar_si_hace_falta(aparato);
                }
                if let Some(o) = &mut m.ordenes
                    && let Err(f) = o.mandar(aparato, ORDEN_ANUNCIO, 0, &[])
                {
                    self.diario.avisar(format!("no se pudo confirmar el anuncio: {}", f));
                }
                self.cuenta.anuncios = self.cuenta.anuncios.saturating_add(1);
            }
        }
        if estado.arriba && m.rasgos & F_SPEED_DUPLEX != 0 {
            estado.velocidad = config32(aparato, CFG_VELOCIDAD).ok().filter(|&v| v <= 0x7FFF_FFFF).unwrap_or(0);
            estado.duplex = match config8(aparato, CFG_DUPLEX) {
                Ok(0) => 1,
                Ok(1) => 2,
                _ => 0,
            };
        }
        let cambio = estado != self.enlace;
        self.enlace = estado;
        cambio.then_some(estado)
    }

    /// El aparato pidió reiniciarse o una cola se rompió: se arma de nuevo.
    fn recuperar(&mut self, motivo: &str) {
        self.cuenta.reinicios = self.cuenta.reinicios.saturating_add(1);
        self.diario.avisar(format!("{}: se arma de nuevo", motivo));
        if let Err(f) = self.arrancar() {
            self.diario.avisar(format!("no volvió: {}", f));
            self.ausente = true;
        }
    }

    fn quieto(&mut self) {
        // Primero se detiene el aparato: después se puede soltar su memoria.
        if let Err(f) = self.aparato.reiniciar() {
            self.diario.avisar(format!("no se pudo detener la red virtio: {}", f));
        }
        self.marcha = None;
    }
}

impl Drop for Modulo {
    fn drop(&mut self) {
        self.quieto();
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        let mut t = format!(
            "red virtio, {}; {} par(es) de colas, MTU {} de {}",
            self.enlace.texto(),
            self.pares,
            self.mtu,
            self.mtu_maximo
        );
        match &self.marcha {
            Some(m) => {
                t.push_str(&format!("\ncaracterísticas {:#x}, cabecera de {} bytes", m.rasgos, m.cabecera));
                for (i, e) in m.envios.iter().enumerate() {
                    t.push_str(&format!("\nenvío {}: {} en vuelo", i, e.en_vuelo()));
                }
            }
            None => t.push_str("\nquieta"),
        }
        t
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        self.quieto();
        alloc::vec![String::from("red virtio reiniciada y quieta")]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.arrancar()?;
        self.mirar_enlace();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("red virtio armada de nuevo")] })
    }
}

impl ControladorRed for Modulo {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn chip(&self) -> String {
        String::from("virtio-net")
    }

    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if self.marcha.is_none() || self.ausente {
            return None;
        }
        if self.aparato.necesita_reinicio() {
            self.recuperar("la red virtio pidió reiniciarse");
        }
        self.mirar_enlace()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        let mut tramas = Vec::new();
        let Some(mut m) = self.marcha.take() else { return Novedades::default() };
        self.cuenta.interrupciones = self.cuenta.interrupciones.saturating_add(1);
        // Con pocos vectores las colas comparten aviso: se revisan todas.
        let mut quedan = false;
        for par in 0..m.recepciones.len() {
            quedan |= self.recibir(&mut m, par, &mut tramas);
        }
        m.envios.iter_mut().for_each(Envios::recoger);
        let confirmar = match numero {
            n if n >= AVISO_RX && n < AVISO_RX + u32::from(self.pares) => ((n - AVISO_RX) * 2) as u16,
            n if n >= AVISO_TX && n < AVISO_TX + u32::from(self.pares) => ((n - AVISO_TX) * 2 + 1) as u16,
            _ => 0,
        };
        if quedan {
            if let Err(f) = self.avisos.avisar(numero.max(AVISO_RX), [0; 4]) {
                self.diario.avisar(format!("no se pudo seguir recibiendo: {}", f));
            }
        }
        if let Err(f) = self.aparato.confirmar(confirmar) {
            self.diario.avisar(format!("no se pudo confirmar la interrupción: {}", f));
        }
        let rota = m.rota();
        self.marcha = Some(m);
        if rota {
            self.recuperar("una cola de la red virtio se rompió");
        }
        let enlace = if numero == AVISO_CONFIG || numero == 0 { self.mirar_enlace() } else { None };
        Novedades { tramas, enlace }
    }

    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        let mtu = usize::from(self.mtu);
        let Some(m) = self.marcha.as_mut() else { return Err(ErrorTx::Suspendido) };
        if envio.vlan.is_some() {
            return Err(ErrorTx::NoSoportado);
        }
        let largo = envio.datos.len();
        let tope = if envio.segmentar.is_some() { TRAMA_MAXIMA } else { mtu + 18 };
        if largo < 14 || largo > tope {
            return Err(ErrorTx::Medida);
        }
        let cabecera = cabecera_de_envio(m, envio)?;
        let pares = m.envios.len().max(1);
        let largo_cabecera = m.cabecera;
        let e = m.envios.get_mut(usize::from(envio.cola) % pares).ok_or(ErrorTx::Suspendido)?;
        match e.mandar(&cabecera[..largo_cabecera], envio.datos) {
            Ok(()) => {
                e.cola.avisar_si_hace_falta(&*self.aparato);
                self.cuenta.tx_tramas = self.cuenta.tx_tramas.saturating_add(1);
                self.cuenta.tx_bytes = self.cuenta.tx_bytes.saturating_add(largo as u64);
                Ok(())
            }
            Err(no) => {
                self.cuenta.tx_errores = self.cuenta.tx_errores.saturating_add(1);
                Err(match no {
                    NoCabe::Llena => ErrorTx::ColaLlena,
                    NoCabe::Larga => ErrorTx::Medida,
                })
            }
        }
    }

    fn capacidades(&self) -> Capacidades {
        let rasgos = self.marcha.as_ref().map_or(0, |m| m.rasgos);
        let tso = F_HOST_TSO4 | F_HOST_TSO6;
        Capacidades {
            mtu_maximo: self.mtu_maximo,
            colas_envio: self.pares,
            colas_recepcion: self.pares,
            suma_envio: rasgos & F_CSUM != 0,
            suma_recepcion: rasgos & F_GUEST_CSUM != 0,
            segmentacion: if rasgos & tso == tso { 65_535 } else { 0 },
            filtro: rasgos & F_CTRL_RX != 0,
            promiscuo: rasgos & F_CTRL_RX != 0,
            ..Capacidades::default()
        }
    }

    fn contadores(&self) -> Contadores {
        let c = &self.cuenta;
        Contadores {
            rx_tramas: c.rx_tramas,
            rx_bytes: c.rx_bytes,
            rx_errores: c.rx_errores,
            rx_perdidas: 0,
            tx_tramas: c.tx_tramas,
            tx_bytes: c.tx_bytes,
            tx_errores: c.tx_errores,
            interrupciones: c.interrupciones,
            otros: alloc::vec![
                (String::from("sumas completadas al recibir"), c.sumas_completadas),
                (String::from("anuncios tras migrar"), c.anuncios),
                (String::from("reinicios"), c.reinicios),
            ],
        }
    }

    fn fijar_mac(&mut self, mac: [u8; 6]) -> Result<(), Fallo> {
        self.poner_mac(mac)?;
        self.mac = mac;
        self.mac_cambiada = true;
        Ok(())
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        if !(68..=self.mtu_maximo).contains(&mtu) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el MTU {} no está entre 68 y {}", mtu, self.mtu_maximo)));
        }
        self.mtu = mtu;
        Ok(())
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.poner_filtro(filtro)?;
        self.filtro = Some(filtro.clone());
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let aparato = aparato.virtio()?;
    let dma = aparato.dma()?;
    let mut modulo = Modulo {
        aparato,
        dma,
        avisos,
        marcha: None,
        mac: [0; 6],
        mac_cambiada: false,
        mtu: 1500,
        mtu_maximo: 1500,
        pares: 1,
        filtro: None,
        enlace: EstadoEnlace::default(),
        ausente: false,
        cuenta: Cuenta {
            rx_tramas: 0,
            rx_bytes: 0,
            rx_errores: 0,
            tx_tramas: 0,
            tx_bytes: 0,
            tx_errores: 0,
            interrupciones: 0,
            sumas_completadas: 0,
            anuncios: 0,
            reinicios: 0,
        },
        diario,
    };
    modulo.arrancar()?;
    if modulo.marcha.as_ref().is_some_and(|m| m.tiene(F_MAC)) {
        modulo.aparato.leer_config(CFG_MAC, &mut modulo.mac)?;
    }
    if modulo.mac == [0; 6] || modulo.mac[0] & 1 != 0 {
        let mut mac = [0u8; 6];
        nv::llamada::azar_obtener(&mut mac).map_err(|e| Fallo::sistema("una dirección MAC al azar", e))?;
        mac[0] = (mac[0] & 0xfc) | 0x02;
        modulo.diario.avisar("la red virtio no trae una dirección MAC: se usa una local al azar");
        // Si no se puede programar, solo llegará si el aparato no filtra.
        if let Err(f) = modulo.fijar_mac(mac) {
            modulo.diario.avisar(format!("no se pudo programar en el aparato: {}", f));
            modulo.mac = mac;
        }
    }
    modulo.mirar_enlace();
    Ok(Box::new(modulo))
}
