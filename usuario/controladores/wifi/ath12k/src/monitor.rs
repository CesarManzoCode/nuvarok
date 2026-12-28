//! El monitor del QCN9274, que tiene anillos propios: el MAC deja en búferes del
//! equipo tanto las tramas como el estado, una lista de TLV que dice en qué
//! búfer quedó cada trozo y cómo llegó.

use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::wifi::{Trama, recibida};
use controlador::pci::{Dma, dma};
use qualcomm_wifi::htt::{AnilloFw, Clase, Via};
use qualcomm_wifi::le::{Armado, o16, o32};
use qualcomm_wifi::mac::Suceso;
use qualcomm_wifi::monitor::TODAS;
use qualcomm_wifi::radio_srng::Cuentas;
use qualcomm_wifi::srng::{Anillo, Pedido, Punteros, Sentido, Ventana};
use qualcomm_wifi::zona::{BUFFER, Zona};

/// Los dos anillos: el común de búferes y el de llegada del primer MAC.
const ANILLO_BUFERES: u16 = 168;
const ANILLO_DESTINO: u16 = 184;
const BUFERES: usize = 2048;

// Los TLV del estado que interesan.
const FIN_PPDU: u64 = 193;
const INICIO_MPDU: u64 = 194;
const FIN_MPDU: u64 = 195;
const FIN_MSDU: u64 = 197;
const FIN_ESTADO: u64 = 294;
const TROZO: u64 = 442;

/// El MPDU que se está juntando.
#[derive(Default)]
struct Mpdu {
    /// Cada trozo, y si su MSDU sigue en el siguiente.
    trozos: Vec<(Vec<u8>, bool)>,
    decapsulado: u32,
    malo: bool,
}

pub struct Monitor {
    pub puesto: bool,
    buferes: Anillo,
    destino: Anillo,
    zona: Zona,
    en_chip: Vec<bool>,
    libres: Vec<u16>,
    mpdu: Mpdu,
}

impl Monitor {
    pub fn nuevo(dma_: &Dma, v: &mut Ventana, p: &Punteros, msi: (u64, u32)) -> Result<Monitor, Fallo> {
        let anillo = |id: u16, sentido: Sentido, entradas: u32, msi: Option<(u64, u32)>| Pedido {
            id,
            sentido,
            base: 0,
            cabeza: 0,
            palabras: 4,
            entradas,
            msi,
            lote: u32::from(msi.is_some()),
            espera_us: if msi.is_some() { 256 } else { 0 },
            umbral_bajo: 0,
        };
        Ok(Monitor {
            puesto: false,
            buferes: Anillo::nuevo(dma_, v, p, &anillo(ANILLO_BUFERES, Sentido::Origen, 4096, None))?,
            destino: Anillo::nuevo(dma_, v, p, &anillo(ANILLO_DESTINO, Sentido::Destino, 2048, Some(msi)))?,
            zona: Zona::nueva(dma_, BUFERES)?,
            en_chip: alloc::vec![false; BUFERES],
            libres: (0..BUFERES as u16).rev().collect(),
            mpdu: Mpdu::default(),
        })
    }

    /// Los anillos que hay que presentarle al firmware.
    pub fn anillos_fw(&self, p: &Punteros, msi: (u64, u32)) -> [AnilloFw; 2] {
        let uno = |a: &Anillo, clase: Clase, via: Via, aviso: bool| {
            let (cabeza, cola) = a.direcciones_lmac(p);
            AnilloFw {
                mac: 0,
                clase,
                via,
                base: a.bus(),
                palabras: a.palabras() as u16,
                entradas: a.entradas,
                cabeza,
                cola,
                msi: aviso.then_some(msi),
                lote: u32::from(aviso),
                espera_us: if aviso { 256 } else { 0 },
                umbral_bajo: 0,
            }
        };
        [uno(&self.buferes, Clase::BufMonitorBe, Via::SwAHw, false), uno(&self.destino, Clase::DestinoMonitorBe, Via::HwASw, true)]
    }

    /// La elección de qué se copia: todo lo que se oiga, o nada.
    pub fn filtro(&self, si: bool) -> Vec<u8> {
        // Primer MAC; vale el umbral de descarte y queda encendido el monitor.
        let info0 = 0xc | 1 << 8 | Clase::DestinoMonitorBe.numero() << 16 | 1 << 27 | u32::from(si) << 28;
        // Búferes de 2048 y 7 como largo de las de gestión, control y datos.
        let largos = BUFFER as u32 | 7 << 16 | 7 << 19 | 7 << 22;
        // De `mpdu_start` a `per_msdu_header` y de `ppdu_start` a la
        // información de usuario, sin `attention`.
        let (tramas, tlv) = if si { (TODAS, 0x3f7f) } else { ([0; 4], 0) };
        let mut m = Armado::nuevo();
        m.u32(info0).u32(largos);
        for t in tramas {
            m.u32(t);
        }
        // Sin desplazamientos propios; descarte a las 32 y que se anoten las
        // tres clases; la trama, a 8 bytes del comienzo.
        m.u32(tlv).ceros(16).u32(32 | 1 << 17 | 1 << 18 | 1 << 19).ceros(16).u32(1 | 1 << 1);
        m.0
    }

    pub fn alimentar(&mut self, v: &mut Ventana, p: &Punteros) {
        let mut puso = false;
        while let Some(&i) = self.libres.last() {
            let Some(d) = self.buferes.reservar(p) else { break };
            self.libres.pop();
            let bus = self.zona.bus(usize::from(i));
            self.buferes.escribir(d, 0, bus as u32);
            self.buferes.escribir(d, 1, (bus >> 32) as u32);
            self.buferes.escribir(d, 2, u32::from(i));
            self.buferes.escribir(d, 3, 0);
            if let Some(x) = self.en_chip.get_mut(usize::from(i)) {
                *x = true;
            }
            puso = true;
        }
        if puso {
            self.buferes.publicar(v, p);
        }
    }

    /// El chip devolvió el búfer `i`; `None` si no lo tenía.
    fn devuelto(&mut self, galleta: u32) -> Option<usize> {
        let i = (galleta & 0x3_ffff) as usize;
        let x = self.en_chip.get_mut(i)?;
        if !core::mem::replace(x, false) {
            return None;
        }
        self.libres.push(i as u16);
        Some(i)
    }

    pub fn atender(&mut self, v: &mut Ventana, p: &Punteros, mhz: u16, cuentas: &mut Cuentas, a: &mut Vec<Suceso>) {
        let mut hubo = false;
        for _ in 0..1024 {
            let Some(d) = self.destino.siguiente(p) else { break };
            hubo = true;
            dma::recoger();
            let (galleta, info) = (self.destino.leer(d, 0), self.destino.leer(d, 3));
            // Entrada vacía: no trae búfer.
            if info & (1 << 19) != 0 {
                continue;
            }
            let Some(i) = self.devuelto(galleta) else {
                cuentas.rx_errores = cuentas.rx_errores.wrapping_add(1);
                continue;
            };
            let mut estado = alloc::vec![0u8; ((info & 0xfff) as usize).min(BUFFER)];
            self.zona.leer(i, 0, &mut estado);
            // Vaciado o recortado: solo se recuperan los búferes que nombra.
            let entregar = self.puesto && !matches!((info >> 16) & 3, 1 | 3);
            self.leer_estado(&estado, entregar, mhz, cuentas, a);
        }
        if hubo {
            self.destino.publicar(v, p);
        }
        self.alimentar(v, p);
    }

    fn leer_estado(&mut self, estado: &[u8], entregar: bool, mhz: u16, cuentas: &mut Cuentas, a: &mut Vec<Suceso>) {
        let mut d = 0usize;
        while let Some(cabecera) = estado.get(d..d + 8) {
            let tl = u64::from(o32(cabecera, 0));
            let etiqueta = (tl >> 1) & 0x1ff;
            let mut largo = ((tl >> 10) & 0xfff) as usize;
            // Tras `ppdu_end` vienen los del PHY dentro de su largo: se salta
            // solo su resumen de 4 bytes.
            if etiqueta == FIN_PPDU {
                largo = 4;
            }
            let v = estado.get(d + 8..(d + 8 + largo).min(estado.len())).unwrap_or(&[]);
            match etiqueta {
                INICIO_MPDU => self.mpdu = Mpdu::default(),
                TROZO if v.len() >= 12 => {
                    let cuanto = usize::from(o16(v, 8));
                    let sigue = v.get(10).is_some_and(|&x| x != 0);
                    if let Some(i) = self.devuelto(o32(v, 0)) {
                        // La trama empieza en el byte 8 y acaba 5 después de lo
                        // que cuenta el MAC.
                        let mut datos = alloc::vec![0u8; cuanto.saturating_add(5).min(BUFFER).saturating_sub(8)];
                        self.zona.leer(i, 8, &mut datos);
                        // Un MPDU no pasa de 11 454 bytes: si no termina, se tira.
                        if self.mpdu.trozos.len() < 16 {
                            self.mpdu.trozos.push((datos, sigue));
                        } else {
                            self.mpdu.malo = true;
                        }
                    }
                }
                FIN_MSDU if v.len() >= 124 => {
                    self.mpdu.decapsulado = (o32(v, 76) >> 8) & 0x3;
                    // FCS, desborde y largos mal.
                    self.mpdu.malo |= o32(v, 120) & (1 << 31 | 1 << 27 | 1 << 17 | 1 << 16) != 0;
                }
                FIN_MPDU => {
                    let m = core::mem::take(&mut self.mpdu);
                    if entregar {
                        entregar_mpdu(m, mhz, cuentas, a);
                    }
                }
                FIN_ESTADO => return,
                _ => {}
            }
            d = (d + 8 + largo).next_multiple_of(8);
        }
    }
}

fn entregar_mpdu(m: Mpdu, mhz: u16, cuentas: &mut Cuentas, a: &mut Vec<Suceso>) {
    let mut tramas: Vec<Vec<u8>> = Vec::new();
    match m.decapsulado {
        // «raw»: el MPDU entero en sus trozos.
        0 => tramas.push(m.trozos.into_iter().flat_map(|t| t.0).collect()),
        // «native wifi»: una trama por MSDU, sin el campo de QoS.
        1 => {
            let mut sigue = false;
            for (mut datos, mas) in m.trozos {
                match tramas.last_mut() {
                    Some(t) if sigue => t.append(&mut datos),
                    _ => tramas.push(datos),
                }
                sigue = mas;
            }
            tramas.iter_mut().for_each(reponer_qos);
        }
        _ => {}
    }
    for datos in tramas {
        if m.malo || datos.len() < 10 {
            cuentas.rx_errores = cuentas.rx_errores.wrapping_add(1);
            continue;
        }
        cuentas.rx_tramas = cuentas.rx_tramas.wrapping_add(1);
        cuentas.rx_bytes = cuentas.rx_bytes.wrapping_add(datos.len() as u64);
        a.push(Suceso::Trama(Trama { datos, mhz, ruido: -95, marcas: recibida::ORDENADA, ..Trama::default() }));
    }
}

/// Una trama de datos con QoS lleva tras la cabecera sus 2 bytes, que aquí el
/// chip quitó.
fn reponer_qos(t: &mut Vec<u8>) {
    let (Some(&fc0), Some(&fc1)) = (t.first(), t.get(1)) else { return };
    let cabecera = if fc1 & 3 == 3 { 30 } else { 24 };
    if fc0 & 0x8c == 0x88 && t.len() >= cabecera {
        t.splice(cabecera..cabecera, [0, 0]);
    }
}
