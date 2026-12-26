//! Las órdenes al firmware de la serie 700, sobre la cola de administración.
//! Códigos y formatos cotejados con los encabezados de datos de Intel (I-077).

use alloc::format;
use alloc::vec::Vec;

use controlador::pci::{Dma, Registros};
use controlador::{Causa, Fallo, espera};
use intel_ethernet::adminq::{AQ_RD, ColaAdmin, Orden, RegistrosAq, parametros};

pub const AVISO_ENLACE: u16 = 0x0607;

const REGISTROS: RegistrosAq = RegistrosAq {
    atq_bajo: 0x80000,
    atq_alto: 0x80100,
    atq_largo: 0x80200,
    atq_cabeza: 0x80300,
    atq_cola: 0x80400,
    arq_bajo: 0x80080,
    arq_alto: 0x80180,
    arq_largo: 0x80280,
    arq_cabeza: 0x80380,
    arq_cola: 0x80480,
};

fn u16_de(b: &[u8], d: usize) -> u16 {
    b.get(d..d + 2).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]))
}

fn u32_de(b: &[u8], d: usize) -> u32 {
    b.get(d..d + 4).map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Lo que la función puede usar.
#[derive(Clone, Copy, Debug, Default)]
pub struct Recursos {
    pub colas: u32,
    /// La primera de sus colas en la numeración del chip.
    pub primera_cola: u32,
    pub vectores: u32,
    /// Entradas de la tabla de reparto.
    pub reparto: u32,
}

/// La interfaz virtual (VSI) de la función.
#[derive(Clone, Copy, Debug, Default)]
pub struct Vsi {
    pub seid: u16,
    /// El número con que la conocen las tablas de reparto.
    pub numero: u16,
    /// El planificador de envío de sus colas.
    pub planificador: u16,
}

/// El enlace según el firmware.
#[derive(Clone, Copy, Debug, Default)]
pub struct Enlace {
    pub arriba: bool,
    pub velocidad: u8,
    pub modulo: bool,
}

pub fn leer_enlace(p: &[u8; 16]) -> Enlace {
    Enlace { arriba: p[4] & 0x01 != 0, velocidad: p[3], modulo: p[4] & 0x40 != 0 }
}

pub struct Admin {
    cola: ColaAdmin,
}

impl Admin {
    pub fn nueva(dma: &Dma) -> Result<Admin, Fallo> {
        Ok(Admin { cola: ColaAdmin::nueva(dma, REGISTROS)? })
    }

    pub fn encender(&mut self, r: &Registros) -> Result<(), Fallo> {
        self.cola.encender(r)
    }

    /// Avisa al firmware y apaga las dos colas.
    pub fn apagar(&mut self, r: &Registros) {
        if self.cola.encendida() {
            let _ = self.cola.mandar(r, Orden::nueva(0x0003).con([1, 0, 0, 0]), None);
            self.cola.apagar(r);
        }
    }

    fn orden(&mut self, r: &Registros, codigo: u16, p: [u32; 4]) -> Result<Orden, Fallo> {
        self.cola.mandar(r, Orden::nueva(codigo).con(p), None)
    }

    /// Una orden cuyo búfer lee el firmware.
    fn dar(&mut self, r: &Registros, codigo: u16, p: [u32; 4], datos: &mut [u8]) -> Result<Orden, Fallo> {
        let mut o = Orden::nueva(codigo).con(p);
        o.banderas |= AQ_RD;
        self.cola.mandar(r, o, Some(datos))
    }

    pub fn evento(&mut self, r: &Registros) -> Option<(u16, [u8; 16])> {
        self.cola.evento(r).map(|e| (e.orden.codigo, e.orden.bytes()))
    }

    /// Versión del firmware y de su interfaz.
    pub fn version(&mut self, r: &Registros) -> Result<((u16, u16), (u16, u16)), Fallo> {
        let o = self.orden(r, 0x0001, [0; 4])?;
        let [_, _, fw, api] = o.parametros;
        Ok(((fw as u16, (fw >> 16) as u16), (api as u16, (api >> 16) as u16)))
    }

    /// El arranque por red deja el chip en un modo que hay que dejar.
    pub fn salir_de_pxe(&mut self, r: &Registros) {
        let _ = self.orden(r, 0x0110, [2, 0, 0, 0]);
        r.escribir32(0x12a500, 1);
    }

    pub fn recursos(&mut self, r: &Registros) -> Result<Recursos, Fallo> {
        let mut b = alloc::vec![0u8; 4096];
        let o = self.cola.mandar(r, Orden::nueva(0x000a), Some(&mut b))?;
        let cuantos = (o.parametros[1] as usize).min(b.len() / 32);
        let mut c = Recursos::default();
        for e in b.chunks_exact(32).take(cuantos) {
            let (numero, fisico) = (u32_de(e, 4), u32_de(e, 12));
            match u16_de(e, 0) {
                0x40 => c.reparto = numero,
                0x42 => (c.colas, c.primera_cola) = (numero, fisico),
                0x43 => c.vectores = numero,
                _ => {}
            }
        }
        if c.colas == 0 {
            return Err(Fallo::protocolo("el firmware no dio ninguna cola a esta función"));
        }
        Ok(c)
    }

    pub fn mac(&mut self, r: &Registros) -> Result<[u8; 6], Fallo> {
        let mut b = [0u8; 24];
        let o = self.cola.mandar(r, Orden::nueva(0x0107), Some(&mut b))?;
        if o.parametros[0] & 0x10 == 0 {
            return Err(Fallo::protocolo("el firmware no tiene la dirección de esta función"));
        }
        Ok([b[0], b[1], b[2], b[3], b[4], b[5]])
    }

    /// La VSI de la función: la primera de ese tipo en el conmutador.
    pub fn vsi(&mut self, r: &Registros) -> Result<u16, Fallo> {
        let mut b = alloc::vec![0u8; 4096];
        self.cola.mandar(r, Orden::nueva(0x0200), Some(&mut b))?;
        let cuantos = usize::from(u16_de(&b, 0)).min((b.len() - 16) / 16);
        b[16..]
            .chunks_exact(16)
            .take(cuantos)
            .find(|e| e[0] == 19)
            .map(|e| u16_de(e, 2))
            .ok_or_else(|| Fallo::protocolo(format!("el conmutador no tiene una VSI entre sus {cuantos} elementos")))
    }

    fn leer_vsi(&mut self, r: &Registros, seid: u16) -> Result<(u16, [u8; 128]), Fallo> {
        let mut b = [0u8; 128];
        let o = self.cola.mandar(r, Orden::nueva(0x0212).con([u32::from(seid), 0, 0, 0]), Some(&mut b))?;
        Ok(((o.parametros[0] >> 16) as u16, b))
    }

    /// Le da sus colas (`2^exponente`, desde la primera) y decide qué hace con
    /// las etiquetas de VLAN.
    pub fn configurar_vsi(&mut self, r: &Registros, seid: u16, exponente: u32, quitar_vlan: bool) -> Result<Vsi, Fallo> {
        let (_, mut b) = self.leer_vsi(r, seid)?;
        // Secciones que cambian: seguridad, VLAN y reparto de colas.
        b[0..2].copy_from_slice(&0x0046u16.to_le_bytes());
        b[6] = 0;
        // Admite con y sin etiqueta; quitarla a la llegada o no tocarla.
        b[12] = 0x03 | if quitar_vlan { 0x00 } else { 0x18 };
        b[28..30].copy_from_slice(&0u16.to_le_bytes());
        b[30..78].fill(0);
        b[62..64].copy_from_slice(&((exponente.min(6) << 9) as u16).to_le_bytes());
        self.dar(r, 0x0211, [u32::from(seid), 0, 0, 0], &mut b)?;
        let (numero, b) = self.leer_vsi(r, seid)?;
        Ok(Vsi { seid, numero, planificador: u16_de(&b, 96) & 0x3ff })
    }

    /// Añade (`poner`) o quita filtros de dirección; `vlan` `None` vale para
    /// cualquiera.
    pub fn filtro_mac(&mut self, r: &Registros, seid: u16, poner: bool, lista: &[([u8; 6], Option<u16>)]) -> Result<(), Fallo> {
        for tanda in lista.chunks(32) {
            let mut b = Vec::with_capacity(tanda.len() * 16);
            for (mac, vlan) in tanda {
                let mut e = [0u8; 16];
                e[..6].copy_from_slice(mac);
                e[6..8].copy_from_slice(&vlan.unwrap_or(0).to_le_bytes());
                // Coincidencia exacta; el bit de ignorar la VLAN difiere al quitar.
                e[8] = 0x01 | match (vlan, poner) {
                    (Some(_), _) => 0,
                    (None, true) => 0x04,
                    (None, false) => 0x08,
                };
                b.extend_from_slice(&e);
            }
            let p = [tanda.len() as u32 | u32::from(seid | 0x8000) << 16, 0, 0, 0];
            self.dar(r, if poner { 0x0250 } else { 0x0251 }, p, &mut b)?;
        }
        Ok(())
    }

    pub fn promiscuo(&mut self, r: &Registros, seid: u16, unicast: bool, grupos: bool) -> Result<(), Fallo> {
        // La difusión se acepta siempre.
        let banderas = 0x04u32 | if unicast { 0x01 } else { 0 } | if grupos { 0x02 } else { 0 };
        self.orden(r, 0x0254, [banderas | 0x07 << 16, u32::from(seid), 0, 0])?;
        Ok(())
    }

    pub fn trama_maxima(&mut self, r: &Registros, bytes: u16) -> Result<(), Fallo> {
        // Con CRC.
        self.orden(r, 0x0603, [u32::from(bytes) | 0x04 << 16, 0, 0, 0])?;
        Ok(())
    }

    /// Clave y tabla de reparto en el chip X722.
    pub fn reparto(&mut self, r: &Registros, vsi: u16, clave: &[u8], tabla: &[u8]) -> Result<(), Fallo> {
        let id = u32::from(vsi & 0x3ff) | 0x8000;
        let mut c = clave.to_vec();
        self.dar(r, 0x0b02, [id, 0, 0, 0], &mut c)?;
        let mut t = tabla.to_vec();
        self.dar(r, 0x0b03, [id | 1 << 16, 0, 0, 0], &mut t)?;
        Ok(())
    }

    /// Lo que se ha de saber del puerto y el módulo: la respuesta de
    /// capacidades iniciales del PHY.
    fn capacidades_phy(&mut self, r: &Registros) -> Result<Vec<u8>, Fallo> {
        let mut b = alloc::vec![0u8; 536];
        self.cola.mandar(r, Orden::nueva(0x0600).con([0x0002, 0, 0, 0]), Some(&mut b))?;
        Ok(b)
    }

    /// Las velocidades que admite, en los bits del firmware.
    pub fn velocidades(&mut self, r: &Registros) -> Result<u8, Fallo> {
        Ok(self.capacidades_phy(r)?[4])
    }

    /// Anuncia `velocidades` (bits del firmware), con o sin autonegociación.
    pub fn negociar(&mut self, r: &Registros, velocidades: u8, autonegociar: bool) -> Result<(), Fallo> {
        let c = self.capacidades_phy(r)?;
        let v = velocidades & c[4];
        if v == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "ninguna de esas velocidades la admite el puerto"));
        }
        let mut p = [0u8; 16];
        p[0..4].copy_from_slice(&c[0..4]);
        p[4] = v;
        // Pausas y bajo consumo como venían; enlace, autonegociación y cambio
        // en el acto.
        p[5] = (c[5] & 0x07) | 0x28 | if autonegociar { 0x10 } else { 0 };
        p[6..12].copy_from_slice(&c[6..12]);
        p[12] = c[12];
        p[13] = c[13];
        p[14] = c[14] & 0x1f;
        self.orden(r, 0x0601, parametros(&p))?;
        Ok(())
    }

    /// La dirección que reconoce el paquete mágico, también tras un reinicio de
    /// la función.
    pub fn mac_de_despertar(&mut self, r: &Registros, mac: [u8; 6]) -> Result<(), Fallo> {
        // Escribir la dirección local y la de despertar; conservarla.
        let p0 = 0x4200 | u32::from(u16::from_be_bytes([mac[0], mac[1]])) << 16;
        self.orden(r, 0x0108, [p0, u32::from_be_bytes([mac[2], mac[3], mac[4], mac[5]]), 0, 0])?;
        Ok(())
    }

    /// Pide avisos de enlace y de módulo, y devuelve cómo está ahora.
    pub fn enlace(&mut self, r: &Registros) -> Result<Enlace, Fallo> {
        // La máscara calla lo que tiene a 1: se dejan enlace, módulo ausente y
        // módulo rechazado.
        let callar = !(0x0002u16 | 0x0004 | 0x0100);
        self.orden(r, 0x0613, [0, 0, u32::from(callar), 0])?;
        // El enlace puede tardar en leerse tras un reinicio.
        let mut ultimo = Fallo::plazo("el estado del enlace");
        for _ in 0..3 {
            match self.orden(r, AVISO_ENLACE, [0x3, 0, 0, 0]) {
                Ok(o) => return Ok(leer_enlace(&o.bytes())),
                Err(f) => ultimo = f,
            }
            espera::pausa_ms(100);
        }
        Err(ultimo)
    }
}
